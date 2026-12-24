//! One bucket's indexes on this node.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::lock::Mutex as AsyncMutex;
use pscale_bucket::Fence;
use pscale_clock::Timestamp;
use pscale_fold::{Failed, Rows, later};

use super::build::Building;
use super::open::Open;
use super::{Node, Wanted, WantedIndexes};
use crate::index::{Result, lock};
use crate::set::IndexKey;
use crate::{IndexSet, SearchIndex};

/// How often open indexes that nobody searches get what was committed.
const TEND: Duration = Duration::from_secs(1);

/// Where an index is open, if it is.
#[derive(Default)]
pub(super) struct Slot {
    /// Held by whoever opens it or applies commits: searches that come meanwhile wait.
    pub(super) open: AsyncMutex<Option<Open>>,
    /// Somebody searched it since it was last looked at.
    used: AtomicBool,
    /// When that was seen.
    last: Mutex<Timestamp>,
}

/// What can go wrong with an index again and again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Work {
    Build,
    Merge,
}

/// What the leader is about to do, and did.
#[derive(Default)]
pub(super) struct Plans {
    /// The leadership this is of.
    pub(super) fence: Option<Fence>,
    pub(super) builds: BTreeMap<IndexKey, Building>,
    pub(super) failed: BTreeMap<(IndexKey, Work), Failed>,
    /// The last merge of each index was begun at this fold, when it had so many segments. Another at the
    /// same would be the one that came to nothing: what that left to delete wakes the bucket each
    /// hour, and is not to bring on the next.
    pub(super) merged: BTreeMap<IndexKey, (u64, usize)>,
    /// What there was to be when this was last asked.
    pub(super) wanted: WantedIndexes,
    /// The last job looked after open indexes: now it is another's turn, however long that took.
    pub(super) just_tended: bool,
    /// There was nothing left to do for these.
    pub(super) seen: Option<WantedIndexes>,
    /// When open indexes were last looked after, and with which manifest.
    pub(super) tended: (Timestamp, u64),
}

pub(super) struct Part {
    pub(super) node: Arc<Node>,
    pub(super) bucket: u64,
    slots: Mutex<BTreeMap<IndexKey, Arc<Slot>>>,
    pub(super) plans: Mutex<Plans>,
}

impl Part {
    pub(super) fn new(node: Arc<Node>, bucket: u64) -> Self {
        Part {
            node,
            bucket,
            slots: Mutex::default(),
            plans: Mutex::default(),
        }
    }

    pub(super) fn slot(&self, key: IndexKey) -> Option<Arc<Slot>> {
        lock(&self.slots).get(&key).cloned()
    }

    pub(super) fn open(&self) -> usize {
        let slots = lock(&self.slots);
        let open = |s: &&Arc<Slot>| s.open.try_lock().is_none_or(|o| o.is_some());
        slots.values().filter(open).count()
    }

    pub(super) async fn reader(
        &self,
        rows: &dyn Rows,
        key: IndexKey,
        wanted: &Arc<Wanted>,
    ) -> Result<Arc<SearchIndex>> {
        let slot = Arc::clone(lock(&self.slots).entry(key).or_default());
        slot.used.store(true, Ordering::Relaxed);
        let mut open = slot.open.lock().await;
        // Out of its place while it takes commits: if that ends early, it lacks some.
        let here = open.take().filter(|o| o.serves(wanted));
        if let Some(o) = here.and_then(|o| o.drained().ok()) {
            return Ok(Arc::clone(&open.insert(o).index));
        }
        let new = self.node.open(rows, key, wanted).await?.drained()?;
        Ok(Arc::clone(&open.insert(new).index))
    }

    /// When open indexes are to be looked after, if some are.
    pub(super) fn tend_at(&self, plans: &Plans) -> Option<Timestamp> {
        let any = !lock(&self.slots).is_empty();
        any.then(|| later(plans.tended.0, TEND))
    }

    /// Has every open index take over `set` and what was committed, and closes those that are of no use.
    pub(super) async fn tend(&self, set: &IndexSet, wanted: &WantedIndexes, at: Timestamp) {
        let slots: Vec<_> = lock(&self.slots)
            .iter()
            .map(|(key, slot)| (*key, Arc::clone(slot)))
            .collect();
        for (key, slot) in slots {
            // Whoever has it is a search, which does this too, or opens it.
            let Some(mut open) = slot.open.try_lock() else {
                continue;
            };
            let idle = {
                let mut last = lock(&slot.last);
                if slot.used.swap(false, Ordering::Relaxed) || *last == Timestamp::ZERO {
                    *last = at;
                }
                at >= later(*last, self.node.settings.idle)
            };
            // One that the set lacks commits of can still give them: else it is built anew.
            let lent = set.get(key).is_some_and(|i| i.behind);
            let keep = |o: &Open| (!idle || lent) && wanted.get(&key).is_some_and(|w| o.serves(w));
            if let Some(o) = open.take().filter(keep)
                && let Ok(o) = o.follow(&self.node, set).await
                && o.index.maintain().is_ok()
            {
                *open = Some(o);
                continue;
            }
            drop(open);
            self.forget(key, &slot);
        }
    }

    /// The slot of an index that was closed goes too, unless a search found it again meanwhile.
    fn forget(&self, key: IndexKey, slot: &Arc<Slot>) {
        let mut slots = lock(&self.slots);
        if Arc::strong_count(slot) <= 2 {
            slots.remove(&key);
        }
    }

    /// Closes what is open: another node leads, whose commits this one does not hear of in time.
    pub(super) fn rest(&self) {
        // A build has a transaction open, which ends without this lock.
        let builds = std::mem::take(&mut lock(&self.plans).builds);
        drop(builds);
        let slots: Vec<_> = {
            let slots = lock(&self.slots);
            slots.iter().map(|(k, s)| (*k, Arc::clone(s))).collect()
        };
        for (key, slot) in slots {
            // Whoever has it is a search: it is closed next time.
            let Some(mut open) = slot.open.try_lock() else {
                continue;
            };
            let gone = open.take();
            drop(open);
            drop(gone);
            self.forget(key, &slot);
        }
    }
}

impl Plans {
    pub(super) fn fails(&mut self, key: IndexKey, work: Work, at: Timestamp) {
        self.failed.entry((key, work)).or_default().again(at);
    }

    pub(super) fn waits(&self, key: IndexKey, work: Work, at: Timestamp) -> bool {
        let until = self.failed.get(&(key, work)).and_then(Failed::next);
        until.is_some_and(|until| at < until)
    }
}
