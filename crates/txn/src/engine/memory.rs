//! What the engine holds in memory: every transaction's writes and locks beside the committed
//! data, against one bound.

use super::Engine;
use crate::txn::Txn;
use crate::{TxnError, TxnId};

impl Engine {
    /// Brings the total of buffered bytes up to what `id` holds now; returns those of its writes and locks.
    pub(super) fn recharge(&mut self, id: TxnId) -> usize {
        let Some(txn) = self.txns.get_mut(&id) else {
            return 0;
        };
        let own = txn.writes.bytes() + txn.lock_bytes;
        let now = own + txn.reads.as_ref().map_or(0, |r| r.memory());
        self.buffered = self.buffered - txn.charged + now;
        txn.charged = now;
        own
    }

    /// Charges what `id` just took, failing it past its own limit or the node's.
    pub(super) fn charge(&mut self, id: TxnId) -> Result<(), TxnError> {
        if self.recharge(id) > self.settings.max_write_bytes {
            return Err(self.fail(id, TxnError::WriteSetTooLarge));
        }
        let full = |e: &Self| e.memory_bytes() > e.settings.max_memory_bytes;
        if full(self) {
            // Moves kept for a snapshot that may never come go first.
            self.prune_moves();
        }
        if full(self) {
            return Err(self.fail(id, TxnError::OutOfMemory));
        }
        Ok(())
    }

    /// Bytes of committed data, moved rows, and every transaction's writes, locks and reads remembered.
    pub fn memory_bytes(&self) -> usize {
        self.data.bytes() + self.moved_bytes() + self.buffered
    }

    /// Whether committed data is past `storage.memtable_max_bytes`, until folds free it.
    pub(super) fn memory_is_full(&self) -> bool {
        self.data.stored() && self.data.bytes() > self.settings.memtable_max_bytes
    }

    /// Takes `id` out of the open transactions, with what it was charged.
    #[inline]
    pub(super) fn remove(&mut self, id: TxnId) -> Option<Txn> {
        let txn = self.txns.remove(&id)?;
        self.buffered -= txn.charged;
        self.committing.remove(&id);
        self.unplaced.remove(&id);
        self.forget_branch(&txn);
        Some(txn)
    }
}
