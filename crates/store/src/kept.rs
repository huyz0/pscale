//! What somebody keeps with a transaction, to hear how it ended.

use std::sync::OnceLock;

use crate::txn::Txn;

/// What somebody keeps with a transaction, which may be there long after its end.
pub trait Kept: Send + Sync {
    /// The transaction is over. If it was `rolled_back`, nothing of what it wrote is or will be there; if not, it may
    /// have committed, or may do so yet.
    fn over(&self, rolled_back: bool);
}

/// What a transaction keeps, if anything.
#[derive(Default)]
pub(crate) struct Keeps(OnceLock<Box<dyn Kept>>);

impl Keeps {
    /// Tells it, once the store has let go of what was rolled back.
    pub(crate) fn over(&self, rolled_back: bool) {
        if let Some(kept) = self.0.get() {
            kept.over(rolled_back);
        }
    }
}

impl Txn {
    /// Keeps `what`, which hears of its end. The first is kept, and another one dropped.
    pub fn keep(&self, what: Box<dyn Kept>) {
        _ = self.kept.0.set(what);
    }
}
