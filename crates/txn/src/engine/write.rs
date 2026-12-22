//! Row locks, writes and savepoints.

/// Bytes charged per locked key on top of the key, against `max_write_bytes`.
pub(super) const LOCK_OVERHEAD: usize = 48;

/// The largest key and value a file takes (docs/design/storage-format.md).
const MAX_KEY: usize = 8 << 10;
const MAX_VALUE: usize = 1 << 20;

use super::Engine;
use crate::txn::State;
use crate::{Isolation, LockMode, RowLock, Step, TxnError, TxnId, WaitPolicy};

impl Engine {
    /// Takes a row lock (`SELECT ... FOR ...`).
    pub fn lock_row(
        &mut self,
        id: TxnId,
        key: &[u8],
        mode: LockMode,
        policy: WaitPolicy,
    ) -> Result<Step<RowLock>, TxnError> {
        self.acquire(id, key, mode, policy, false)
    }

    fn acquire(
        &mut self,
        id: TxnId,
        key: &[u8],
        mode: LockMode,
        policy: WaitPolicy,
        for_write: bool,
    ) -> Result<Step<RowLock>, TxnError> {
        // Its snapshot need not hold memory, so a newer version could go unseen ([`View`]).
        self.writable(id)?;
        let ts = self.snapshot(id)?;
        if let Some(w) = self.settling_writer(key) {
            return match policy {
                WaitPolicy::NoWait => Err(self.fail(id, TxnError::LockNotAvailable)),
                WaitPolicy::SkipLocked => Ok(Step::Done(RowLock::Skipped)),
                WaitPolicy::Block => Ok(self.wait_for_commit(id, w)),
            };
        }
        let txn = &self.txns[&id];
        let newest = self.data.newest_held(key).filter(|v| v.ts > ts);
        let mut outcome = RowLock::Locked;
        if let Some(newest) = newest
            && txn.writes.get(key).is_none()
            && (mode != LockMode::KeyShare || self.changed_after(key, ts, mode).is_some())
        {
            // Committed already: it fails whoever holds the row now, NOWAIT too.
            if txn.opts.isolation >= Isolation::RepeatableRead {
                return Err(self.fail(id, TxnError::SerializationFailure));
            }
            outcome = if newest.value.is_none() && !for_write {
                RowLock::Deleted
            } else {
                RowLock::Changed
            };
        }
        if outcome == RowLock::Deleted {
            self.cancel_wait(id);
            return Ok(Step::Done(outcome));
        }
        if let Some(blocker) = self.locks.row_blocker(key, id, mode) {
            return match policy {
                WaitPolicy::NoWait => Err(self.fail(id, TxnError::LockNotAvailable)),
                WaitPolicy::SkipLocked => Ok(Step::Done(RowLock::Skipped)),
                WaitPolicy::Block => Ok(self.wait_for(id, key, mode, blocker)),
            };
        }
        self.stop_waiting(id, key, mode);
        self.hold(id, key, mode)?;
        Ok(Step::Done(outcome))
    }

    /// Grants `mode` on `key` to `id`, which nothing blocks, and charges it.
    pub(super) fn hold(&mut self, id: TxnId, key: &[u8], mode: LockMode) -> Result<(), TxnError> {
        let txn = self.txns.get_mut(&id).expect("active");
        self.locks.grant(key, id, mode, txn.depth);
        if !txn.locked.contains(key) {
            txn.locked.insert(Box::from(key));
            txn.lock_bytes += LOCK_OVERHEAD + key.len();
            self.charge(id)?;
        }
        Ok(())
    }

    /// Writes `key` (`None` deletes) under a row lock: `FOR UPDATE` strength
    /// if `key_update` (a delete, or an update of a key column), else
    /// `FOR NO KEY UPDATE`. A write is a put: an `INSERT`, or an `UPDATE` or
    /// `DELETE` after [`Engine::lock_row`] has locked the row and, at READ
    /// COMMITTED, the caller has re-checked a changed one. A write does not
    /// re-check by itself, and at READ COMMITTED it lands over a concurrent
    /// change; at REPEATABLE READ and SERIALIZABLE that change fails it with `40001`.
    pub fn write(
        &mut self,
        id: TxnId,
        key: &[u8],
        value: Option<&[u8]>,
        key_update: bool,
    ) -> Result<Step<()>, TxnError> {
        let mode = if key_update {
            LockMode::Update
        } else {
            LockMode::NoKeyUpdate
        };
        match self.acquire(id, key, mode, WaitPolicy::Block, true)? {
            Step::Wait(w) => return Ok(Step::Wait(w)),
            Step::Done(_) => {}
        }
        self.put(id, key, value)?;
        Ok(Step::Done(()))
    }

    /// Buffers a write whose conflicts are decided, with SSI's edges from its readers.
    pub(super) fn put(
        &mut self,
        id: TxnId,
        key: &[u8],
        value: Option<&[u8]>,
    ) -> Result<(), TxnError> {
        if key.len() > MAX_KEY || value.is_some_and(|v| v.len() > MAX_VALUE) {
            return Err(self.fail(id, TxnError::RowTooLarge));
        }
        let txn = self.txns.get_mut(&id).expect("active");
        let first = txn.writes.get(key).is_none();
        txn.writes.put(key, value);
        if first {
            self.pending.entry(Box::from(key)).or_default().push(id);
        }
        self.charge(id)?;
        if self.is_serializable(id) {
            self.ssi.note_write(id);
            self.conflict_in(id, key)?;
        }
        Ok(())
    }

    /// SSI's edges to serializable `id` from every reader of `key`.
    pub(super) fn conflict_in(&mut self, id: TxnId, key: &[u8]) -> Result<(), TxnError> {
        let readers = self.ssi.readers_of(key);
        let pairs: Vec<(TxnId, TxnId)> = readers.into_iter().map(|r| (r, id)).collect();
        self.edges(id, &pairs)
    }

    /// `SAVEPOINT`: returns its handle.
    pub fn savepoint(&mut self, id: TxnId) -> Result<u32, TxnError> {
        let txn = self.active(id)?;
        let mark = (txn.depth, txn.writes.len());
        txn.savepoints.push(mark);
        txn.depth += 1;
        Ok(mark.0)
    }

    /// `ROLLBACK TO SAVEPOINT`: drops the writes and row locks taken after it; the savepoint stays.
    /// After an error it makes the transaction usable again, keeping what
    /// it held before the savepoint; a transaction SSI has doomed stays doomed.
    pub fn rollback_to(&mut self, id: TxnId, savepoint: u32) -> Result<(), TxnError> {
        let txn = match self.txns.get_mut(&id) {
            Some(t) if t.state.is_open() => t,
            _ => return Err(TxnError::NoSuchTxn),
        };
        let Some(pos) = txn.savepoints.iter().position(|(d, _)| *d == savepoint) else {
            return Err(TxnError::NoSuchSavepoint);
        };
        txn.state = State::Active;
        let depth = txn.savepoints[pos].0;
        txn.savepoints.truncate(pos + 1);
        txn.depth = depth + 1;
        self.drop_after(id, pos);
        Ok(())
    }

    /// Undoes what `id` did after its savepoint at index `pos`: truncates the
    /// write set, unpends the dropped keys and releases the locks taken deeper
    /// than the savepoint, waking their waiters. Postgres does this when the
    /// subtransaction aborts, which is at the error, not at `ROLLBACK TO`.
    pub(super) fn drop_after(&mut self, id: TxnId, pos: usize) {
        let Some(txn) = self.txns.get_mut(&id) else {
            return;
        };
        let (depth, len) = txn.savepoints[pos];
        let dropped = txn.writes.truncate(len);
        let kept = txn.moves.partition_point(|(at, _, _)| *at <= len);
        for (_, old, new) in txn.moves.drain(kept..) {
            txn.lock_bytes -= super::row::move_bytes(&old, new.as_deref());
        }
        let locked: Vec<Box<[u8]>> = txn.locked.iter().cloned().collect();
        for key in &locked {
            self.locks.release(key, id, Some(depth), &mut self.woken);
        }
        let txn = self.txns.get_mut(&id).expect("present");
        for key in locked {
            if !self.locks.holds(&key, id) {
                txn.locked.remove(&key);
                txn.lock_bytes -= LOCK_OVERHEAD + key.len();
            }
        }
        for key in &dropped {
            self.unpend(key, id);
        }
        self.recharge(id);
    }

    /// `RELEASE SAVEPOINT`: forgets it and every later one; its writes and locks stay.
    pub fn release(&mut self, id: TxnId, savepoint: u32) -> Result<(), TxnError> {
        let txn = self.active(id)?;
        let Some(pos) = txn.savepoints.iter().position(|(d, _)| *d == savepoint) else {
            return Err(TxnError::NoSuchSavepoint);
        };
        txn.savepoints.truncate(pos);
        Ok(())
    }
}
