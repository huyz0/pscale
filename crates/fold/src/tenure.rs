//! How long a leader may work on a bucket's files, and which files its node still reads.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use pscale_bucket::{Fence, View, Waste};

use crate::error::FoldError;
use crate::objects::Named;

/// One node's leadership of a group, in one term. The node ends it when it applies an entry of a
/// later term, or is elected again; clones share it.
#[derive(Clone, Debug)]
pub struct Tenure {
    fence: Fence,
    over: Arc<AtomicBool>,
    /// The buckets a folder was made for.
    taken: Arc<Mutex<BTreeSet<u64>>>,
}

impl Tenure {
    /// The leadership `fence` names, begun.
    pub fn new(fence: Fence) -> Self {
        Self {
            fence,
            over: Arc::default(),
            taken: Arc::default(),
        }
    }

    /// Whether this is the first folder of `bucket` in this tenure. A second one would write
    /// other bytes under the ids of the first.
    pub(crate) fn take(&self, bucket: u64) -> bool {
        let mut taken = self.taken.lock().unwrap_or_else(PoisonError::into_inner);
        taken.insert(bucket)
    }

    /// Its epoch and term.
    pub fn fence(&self) -> Fence {
        self.fence
    }

    /// Ends it, for good.
    pub fn end(&self) {
        self.over.store(true, Ordering::Release);
    }

    /// Whether it has ended.
    pub fn is_over(&self) -> bool {
        self.over.load(Ordering::Acquire)
    }

    pub(crate) fn check(&self) -> Result<(), FoldError> {
        if self.is_over() {
            Err(FoldError::Over)
        } else {
            Ok(())
        }
    }
}

/// The views of one bucket alive on this node, whichever tenure made them: one for each bucket
/// and node, kept across tenures. No object they name is deleted by this node.
#[derive(Debug)]
pub struct Held {
    views: Mutex<Vec<Weak<View>>>,
    /// What reads of them did in vain.
    waste: Arc<Waste>,
}

impl Default for Held {
    /// No merge costs less than a second of a core: it takes two PUTs.
    fn default() -> Self {
        Self::waiting_for(1_000_000_000)
    }
}

impl Held {
    /// The first look at what reads waste is for after `least` nanoseconds of it.
    pub fn waiting_for(least: u64) -> Self {
        Self {
            views: Mutex::default(),
            waste: Arc::new(Waste::new(least)),
        }
    }

    /// Where the views count what reads do in vain.
    pub fn waste(&self) -> &Arc<Waste> {
        &self.waste
    }

    fn views(&self) -> std::sync::MutexGuard<'_, Vec<Weak<View>>> {
        self.views.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Counts `view`, which a read loaded itself; a folder's own are counted already.
    pub fn add(&self, view: &Arc<View>) {
        let mut views = self.views();
        forget(&mut views);
        views.push(Arc::downgrade(view));
    }

    /// Every object a view still held names.
    pub(crate) fn ids(&self) -> BTreeSet<Named> {
        let live = self
            .views()
            .iter()
            .filter_map(Weak::upgrade)
            .collect::<Vec<_>>();
        let named = live.iter().flat_map(|v| {
            let m = v.manifest();
            let packs = m.search.iter().flat_map(|s| &s.packs);
            let ssts = m.set.ssts.iter().map(|e| Named::Sst(e.id));
            ssts.chain(packs.map(|&id| Named::Pack(id)))
        });
        named.collect()
    }
}

/// Leaves out the views nobody holds any more.
fn forget(views: &mut Vec<Weak<View>>) {
    views.retain(|v| v.strong_count() > 0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn views_nobody_holds_are_forgotten() {
        let mut views = vec![Weak::new(), Weak::new()];
        forget(&mut views);
        assert!(views.is_empty());
    }
}
