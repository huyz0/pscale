//! What somebody keeps with a transaction, to hear how it ended.

use std::sync::{Mutex, PoisonError};

use crate::txn::Txn;

/// What somebody keeps with a transaction, which may be there long after its end.
pub trait Kept: Send + Sync {
    /// The transaction is over. If it was `rolled_back`, nothing of what it wrote is or will be there; if not, it may
    /// have committed, or may do so yet.
    fn over(&self, rolled_back: bool);
}

/// What a transaction keeps, if anything: a few at most.
#[derive(Default)]
pub(crate) struct Keeps(Mutex<Vec<Box<dyn Kept>>>);

impl Keeps {
    /// Tells each, once the store has let go of what was rolled back.
    pub(crate) fn over(&self, rolled_back: bool) {
        for kept in &*self.0.lock().unwrap_or_else(PoisonError::into_inner) {
            kept.over(rolled_back);
        }
    }
}

impl Txn {
    /// Keeps `what`, which hears of its end.
    pub fn keep(&self, what: Box<dyn Kept>) {
        let mut kept = self.kept.0.lock().unwrap_or_else(PoisonError::into_inner);
        kept.push(what);
    }
}
