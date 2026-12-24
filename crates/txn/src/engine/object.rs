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
        let at = self.keys.enter(key);
        if let Some(blocker) = self.keys[at].locks.queued_blocker(id, mode) {
            return Ok(self.wait_for(id, at, mode, blocker));
        }
        self.stop_waiting(id, at, mode);
        self.hold(id, at, mode)?;
        Ok(Step::Done(()))
    }

    /// Writes `key` past the snapshot check, without a lock of its own: an index entry, whose
    /// row's lock already decided the conflict, or a catalog row under its object's lock. The
    /// newest commit wins where nothing guards the key (the catalog's version row). Rewriting or
    /// deleting a unique index's entry takes [`Engine::lock_object`] on it first, so an insert of
    /// the same key waits for this transaction.
    pub fn write_derived(
        &mut self,
        id: TxnId,
        key: &[u8],
        value: Option<&[u8]>,
    ) -> Result<(), TxnError> {
        self.writable(id)?;
        if self.is_ssi(id) || self.remembers(id) {
            // SSI tracks a transaction from its snapshot, and its age is in its prepare.
            self.snapshot(id)?;
        }
        self.check_size(id, key, value)?;
        let at = self.keys.enter(key);
        self.put(id, at, key, value)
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
