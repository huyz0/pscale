//! Locks on named objects (a table, a relation name) and the writes they guard.
//!
//! They stand for Postgres's heavyweight locks: they ignore the snapshot, because Postgres reads
//! its catalogs at a fresh one, and are granted in arrival order, so writers that overlap for
//! ever cannot starve a waiting DDL.

use super::Engine;
use crate::{LockMode, Step, TxnError, TxnId};

impl Engine {
    /// Locks the object `key` in `mode`, waiting behind conflicting holders and conflicting
    /// requests made earlier, unless `id` already holds the key.
    pub fn lock_object(
        &mut self,
        id: TxnId,
        key: &[u8],
        mode: LockMode,
    ) -> Result<Step<()>, TxnError> {
        self.active(id)?;
        if let Some(blocker) = self.locks.queued_blocker(key, id, mode) {
            self.locks.enqueue_mode(key, id, mode);
            let txn = self.txns.get_mut(&id).expect("active");
            txn.waiting = Some((Box::from(key), mode));
            return Ok(Step::Wait(blocker));
        }
        self.stop_waiting(id, key, mode);
        self.hold(id, key, mode)?;
        Ok(Step::Done(()))
    }

    /// Writes `key` past the snapshot check, without a lock of its own: an index entry, whose
    /// row's lock already decided the conflict, or a catalog row under its object's lock. The
    /// newest commit wins where nothing guards the key (the catalog's version row). Deleting a
    /// unique index's entry takes [`Engine::lock_object`] on it first, so an insert of the same
    /// key waits for this transaction.
    pub fn write_derived(
        &mut self,
        id: TxnId,
        key: &[u8],
        value: Option<&[u8]>,
    ) -> Result<(), TxnError> {
        self.writable(id)?;
        if self.is_serializable(id) {
            // SSI tracks a transaction from its snapshot.
            self.snapshot(id)?;
        }
        self.put(id, key, value)
    }

    /// Fails the transaction as an error in a statement does: under a savepoint only the
    /// innermost subtransaction's writes and locks go. Ends a wait the session gave up
    /// (`lock_timeout`, a cancel).
    pub fn fail_statement(&mut self, id: TxnId) {
        if self.active(id).is_ok() {
            // The caller reports its own error; this one only marks the state.
            let _ = self.fail(id, TxnError::InFailedTransaction);
        }
    }

    /// Checks that `id` is open and may write.
    pub(super) fn writable(&mut self, id: TxnId) -> Result<(), TxnError> {
        if self.active(id)?.opts.read_only {
            return Err(self.fail(id, TxnError::ReadOnlyTransaction));
        }
        Ok(())
    }
}
