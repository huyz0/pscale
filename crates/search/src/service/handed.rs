//! What a bucket's set is to become: what it has, but for the databases that were handed over.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use pscale_fold::Rows;

use super::open::lags;
use super::part::{Part, Work};
use super::{Handover, Status};
use crate::IndexSet;
use crate::index::{IndexError, Result, lock};
use crate::set::{IndexKey, Segment, State};

/// Each index that there is to be, and what is said about it.
pub(super) type Wanted = BTreeMap<IndexKey, Arc<[u8]>>;

/// The handovers of a bucket that its set does not agree with yet, by database.
#[derive(Default)]
pub(super) struct Handed {
    of: BTreeMap<u64, Handover>,
    /// One came that no round of upkeep of its term has seen.
    pub(super) new: bool,
    /// Those that the set had no room for when it was last looked at.
    full: BTreeSet<IndexKey>,
}

impl Handed {
    /// Keeps `new` unless there is a later one of `db`.
    fn add(&mut self, db: u64, new: Handover) {
        let at = |h: &Handover| (h.term, h.version);
        if self.of.get(&db).is_none_or(|h| at(h) < at(&new)) {
            self.of.insert(db, new);
            self.new = true;
        }
    }

    /// What the leader of `term` is to make of `set`. Forgets the handovers of earlier terms, and those
    /// that `set` agrees with.
    pub(super) fn wanted(&mut self, term: u64, set: &IndexSet) -> Wanted {
        let of = |db: u64| (db, 0)..=(db, u64::MAX);
        self.of.retain(|&db, h| {
            let now = set.indexes().range(of(db)).map(|(k, i)| (k.1, &i.about));
            h.term > term || h.term == term && !now.eq(h.indexes.iter().map(|(id, a)| (*id, a)))
        });
        // One of a term to come is to be looked at as soon as that has begun.
        self.new = self.of.values().any(|h| h.term > term);
        self.full.clear();
        let now = set.indexes().iter();
        let mut wanted: Wanted = now.map(|(k, i)| (*k, Arc::clone(&i.about))).collect();
        for (&db, h) in self.of.iter().filter(|(_, h)| h.term == term) {
            wanted.retain(|k, _| k.0 != db);
            for (&id, about) in &h.indexes {
                let key = (db, id);
                let same = set.get(key).is_some_and(|i| i.about == *about);
                if same || set.fits(key, about) {
                    wanted.insert(key, Arc::clone(about));
                } else {
                    self.full.insert(key);
                }
            }
        }
        wanted
    }
}

impl Part {
    pub(super) fn hand_over(&self, db: u64, new: Handover) {
        let mut plans = lock(&self.plans);
        if plans.fence.is_none_or(|f| f.term <= new.term) {
            plans.handed.add(db, new);
        }
    }

    pub(super) async fn status(&self, rows: &dyn Rows, at: &[u8], key: IndexKey) -> Result<Status> {
        let view = rows.files(at).await.map_err(IndexError::Rows)?;
        let search = view.as_ref().and_then(|v| v.manifest().search.as_ref());
        let set = search.map(|s| self.node.decode(self.bucket, s));
        let set = set.transpose()?;
        let index = set.as_ref().and_then(|s| Some((s, s.get(key)?)));
        if let Some((set, index)) = index.filter(|(_, i)| i.state == State::Ready) {
            let lags = view.is_some_and(|v| lags(set, index, v.manifest()));
            // One that is open here has what the set lacks.
            let ready = !lags || self.is_live(key).unwrap_or(true);
            return Ok(if ready { Status::Ready } else { Status::Behind });
        }
        let plans = lock(&self.plans);
        let goes_on = plans.builds.contains_key(&key) || plans.turn == Some(key);
        let failed = plans.failed.contains_key(&(key, Work::Build));
        Ok(if plans.handed.full.contains(&key) {
            Status::Full
        } else if failed && !goes_on {
            Status::Failed
        } else {
            Status::Building
        })
    }

    pub(super) async fn size(&self, rows: &dyn Rows, at: &[u8], key: IndexKey) -> Result<u64> {
        let view = rows.files(at).await.map_err(IndexError::Rows)?;
        let search = view.as_ref().and_then(|v| v.manifest().search.as_ref());
        let set = search.map(|s| self.node.decode(self.bucket, s));
        let set = set.transpose()?;
        let index = set.as_ref().and_then(|s| s.get(key));
        let segments = index.map_or(&[][..], |i| &i.segments);
        let bytes = |s: &Segment| s.at.region.len + s.at.region.paged;
        Ok(segments.iter().map(bytes).sum())
    }
}
