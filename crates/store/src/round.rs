//! Locks that are taken all or none, by who waits for one of them with none of the others.

use crate::{StoreError, Txn};

/// How often who wants several locks gives back what it has before it waits with it.
pub const ROUNDS: usize = 8;

/// A savepoint that no client knows of. If its future ends early the transaction is as failed as it would be
/// without: what it held before is given up at once and not at the client's next word.
pub struct Round<'a> {
    txn: &'a Txn,
    before: Option<u32>,
}

impl<'a> Round<'a> {
    /// Begins one.
    pub fn begin(txn: &'a Txn) -> Result<Self, StoreError> {
        let before = Some(txn.savepoint()?);
        Ok(Round { txn, before })
    }

    /// Ends it, with the locks since if they are to be `kept`.
    pub fn end(mut self, kept: bool) -> Result<(), StoreError> {
        let Some(before) = self.before.take() else {
            return Ok(());
        };
        if !kept {
            self.txn.rollback_to(before)?;
        }
        self.txn.release(before)
    }
}

impl Drop for Round<'_> {
    fn drop(&mut self) {
        if let Some(before) = self.before {
            // If one of these fails there is no transaction left.
            let undone = self.txn.rollback_to(before);
            let _ = undone.and_then(|()| self.txn.release(before));
            let _ = self.txn.fail_statement();
        }
    }
}
