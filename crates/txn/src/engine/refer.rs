//! What a row that refers to another by a foreign key asks: whether there is one, which then stays
//! (`RI_FKey_check`).

use std::sync::Arc;

use super::{Engine, INDEX_PREFIX, Known, Memory, View};
use crate::keys::KeyId;
use crate::{Isolation, LockMode, Step, Timestamp, TxnError, TxnId};

/// What is under a key that a row refers to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Referred {
    /// A row, which keeps its key until the transaction ends.
    Kept,
    /// None. One that another transaction is only about to insert does not count, unless its commit is on
    /// its way over several groups.
    Missing,
    /// To be seen in the transaction's snapshot: ask [`Engine::read`] with the statement's view and then
    /// [`Engine::lock_current`] for `KEY SHARE`.
    InSnapshot,
}

/// The first byte of the value of a unique index's entry; the key of the row that has it follows, from
/// behind what all keys of its table's rows begin with.
pub const ROW_FOLLOWS: u8 = 1;

/// The key of the row that the entry `key` of a unique index is of, among those stored under `heap`.
pub fn row_behind(key: &[u8], heap: u32, value: &[u8]) -> Option<Vec<u8>> {
    let (&ROW_FOLLOWS, own) = value.split_first()? else {
        return None;
    };
    Some([key.get(..INDEX_PREFIX - 4)?, &heap.to_be_bytes(), own].concat())
}

impl Engine {
    /// Finds the row under `key`, or the entry of a unique index there, and locks it so that its key stays:
    /// at READ COMMITTED the newest, else the one that `view` sees, as long as nobody changed it since.
    /// Waits for who may be about to remove it, or only says so without a place in the queue unless it
    /// `waits`. [`Memory::Below`] is as of [`Engine::insert_unique`].
    ///
    /// Of an entry the row is locked, too, which is stored under `heap`: who locks or removes a row waits
    /// there, holding nothing yet, and is waited for there.
    pub fn refer(
        &mut self,
        id: TxnId,
        view: View,
        (key, heap): (&[u8], Option<u32>),
        known: Option<&Known>,
        waits: bool,
    ) -> Result<Step<Memory<Referred>>, TxnError> {
        self.writable(id)?;
        let look = self.keys.look(key);
        let slot = look.id.map(|at| &self.keys[at]);
        let writer = slot.and_then(|s| match Self::is_spread(key) {
            // Its client may have heard of the commit from another group.
            true => self.committing_below(s.writers(), Timestamp::MAX),
            false => self.settling_writer(s.writers()),
        });
        if let Some(w) = writer {
            return Ok(match waits {
                true => self.wait_for_commit(id, w),
                false => Step::Wait(w),
            });
        }
        let own = slot.and_then(|s| s.write_of(id));
        let own = own.and_then(|at| self.txns[&id].writes.get_at(at, usize::MAX));
        let said = match own.map(|v| v.is_some()) {
            Some(true) => Some(Referred::Kept),
            Some(false) => Some(Referred::Missing),
            None => {
                let level = self.txns[&id].opts.isolation;
                let old = level >= Isolation::RepeatableRead
                    && self.data.first_after(key, view.ts).is_some();
                // What a SERIALIZABLE one reads is to be noted.
                (old || level == Isolation::Serializable).then_some(Referred::InSnapshot)
            }
        };
        if let Some(said) = said {
            self.cancel_wait(id);
            return Ok(Step::Done(Memory::Has(said)));
        }
        let value = match self.newest_value(key, known) {
            Memory::Has(value) => value,
            Memory::Below(base) => return Ok(Step::Done(Memory::Below(base))),
        };
        let Some(value) = value else {
            self.cancel_wait(id);
            return Ok(Step::Done(Memory::Has(Referred::Missing)));
        };
        let row = heap.and_then(|heap| row_behind(key, heap, value));
        if let Some(row) = &row
            && let Some((w, at)) = self.keeps_from(id, row)
        {
            return Ok(match waits {
                true => self.wait_for(id, at, LockMode::KeyShare, w),
                false => Step::Wait(w),
            });
        }
        let mode = LockMode::KeyShare;
        let blocker = slot.and_then(|s| s.locks.row_blocker(id, mode));
        if let (Some(blocker), false) = (blocker, waits) {
            return Ok(Step::Wait(blocker));
        }
        let at = self.keys.enter_at(key, look);
        if let Some(blocker) = blocker {
            return Ok(self.wait_for(id, at, mode, blocker));
        }
        self.stop_waiting(id, at, mode);
        self.hold(id, at, mode)?;
        if let Some(row) = row {
            let at = self.keys.enter(&row);
            self.hold(id, at, mode)?;
        }
        Ok(Step::Done(Memory::Has(Referred::Kept)))
    }

    /// Locks `row`, as `FOR KEY SHARE` does, whatever became of it since any snapshot.
    pub fn keep_key(&mut self, id: TxnId, row: &[u8]) -> Result<Step<()>, TxnError> {
        self.writable(id)?;
        let blocker = self.keeps_from(id, row);
        let (at, mode) = (self.keys.enter(row), LockMode::KeyShare);
        if let Some((blocker, _)) = blocker {
            return Ok(self.wait_for(id, at, mode, blocker));
        }
        self.stop_waiting(id, at, mode);
        self.hold(id, at, mode)?;
        Ok(Step::Done(()))
    }

    /// Who keeps `id` from locking `row` for its key.
    fn keeps_from(&self, id: TxnId, row: &[u8]) -> Option<(TxnId, KeyId)> {
        let at = self.keys.find(row)?;
        let blocker = self.keys[at].locks.row_blocker(id, LockMode::KeyShare)?;
        Some((blocker, at))
    }

    /// The newest version of `key` that is committed, none if that is no value.
    fn newest_value<'a>(
        &'a self,
        key: &[u8],
        known: Option<&'a Known>,
    ) -> Memory<Option<&'a [u8]>> {
        match self.data.latest(key) {
            Memory::Has(v) => Memory::Has(v.and_then(|v| v.value)),
            Memory::Below(base) => match (known, &base.files) {
                (Some(k), Some(f)) if Arc::ptr_eq(&k.files, f) => Memory::Has(k.value.as_deref()),
                _ => Memory::Below(base),
            },
        }
    }

    /// [`RowOp::There`](super::RowOp::There); false also where a commit on its way has to be waited for.
    pub(super) fn is_there(
        &mut self,
        id: TxnId,
        key: &[u8],
        known: Option<&Known>,
    ) -> Result<Memory<bool>, TxnError> {
        self.active(id)?;
        if let Some(own) = self.own_write(id, key, usize::MAX) {
            return Ok(Memory::Has(own.is_some()));
        }
        if self
            .committing_below(self.writers(key), Timestamp::MAX)
            .is_some()
        {
            return Ok(Memory::Has(false));
        }
        Ok(match self.newest_value(key, known) {
            Memory::Has(value) => Memory::Has(value.is_some()),
            Memory::Below(base) => Memory::Below(base),
        })
    }
}
