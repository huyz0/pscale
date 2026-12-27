//! How far a statement that writes came.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use pscale_store::StoreError;
use pscale_txn::TxnError;

use crate::error::Failure;

/// How far a statement that writes came.
#[derive(Default)]
pub(crate) struct Course {
    /// It wrote or locked a row, or tried to.
    wrote: AtomicBool,
    /// It came to a partition that was defined anew after it took its catalog.
    outdated: AtomicBool,
}

impl Course {
    pub(crate) fn has_written(&self) {
        self.wrote.store(true, Relaxed);
    }

    /// Its catalog is too old for a table that it holds the lock of now.
    pub(crate) fn is_outdated(&self) -> Failure {
        self.outdated.store(true, Relaxed);
        StoreError::Txn(TxnError::SerializationFailure).into()
    }

    /// Whether it failed for that alone and did nothing yet, so that it can begin again.
    pub(super) fn may_begin_again(&self) -> bool {
        self.outdated.load(Relaxed) && !self.wrote.load(Relaxed)
    }
}
