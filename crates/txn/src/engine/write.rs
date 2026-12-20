//! Row locks, writes and savepoints.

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
        let ts = self.snapshot(id)?;
        if let Some(blocker) = self.locks.blocker(key, id, mode) {
            return match policy {
                WaitPolicy::NoWait => Err(self.fail(id, TxnError::LockNotAvailable)),
                WaitPolicy::SkipLocked => Ok(Step::Done(RowLock::Skipped)),
                WaitPolicy::Block => {
                    self.locks.enqueue(key, id);
                    self.txns.get_mut(&id).expect("active").waiting = Some((Box::from(key), mode));
                    Ok(Step::Wait(blocker))
                }
            };
        }
        let txn = self.txns.get_mut(&id).expect("active");
        if let Some((k, _)) = txn.waiting.take() {
            self.locks.dequeue(&k, id);
        }
        let iso = txn.opts.isolation;
        let mut outcome = RowLock::Locked;
        if let Some(newest) = self.memtable.latest(key)
            && newest.ts > ts
            && txn.writes.get(key).is_none()
        {
            if iso >= Isolation::RepeatableRead {
                return Err(self.fail(id, TxnError::SerializationFailure));
            }
            outcome = if newest.value.is_none() && !for_write {
                RowLock::Deleted
            } else {
                RowLock::Changed
            };
        }
        if outcome == RowLock::Deleted {
            return Ok(Step::Done(outcome));
        }
        let txn = self.txns.get_mut(&id).expect("active");
        self.locks.grant(key, id, mode, txn.depth);
        if !txn.locked.contains(key) {
            txn.locked.insert(Box::from(key));
        }
        Ok(Step::Done(outcome))
    }

    /// Writes `key` (`None` deletes) under a row lock of `mode`
    /// (`NoKeyUpdate` for an update of non-key columns, `Update` otherwise).
    pub fn write(
        &mut self,
        id: TxnId,
        key: &[u8],
        value: Option<&[u8]>,
        mode: LockMode,
    ) -> Result<Step<()>, TxnError> {
        if self.active(id)?.opts.read_only {
            return Err(self.fail(id, TxnError::ReadOnlyTransaction));
        }
        match self.acquire(id, key, mode, WaitPolicy::Block, true)? {
            Step::Wait(w) => return Ok(Step::Wait(w)),
            Step::Done(_) => {}
        }
        let txn = self.txns.get_mut(&id).expect("active");
        let first = txn.writes.get(key).is_none();
        txn.writes.put(key, value);
        if txn.writes.bytes() > self.settings.max_write_bytes {
            return Err(self.fail(id, TxnError::WriteSetTooLarge));
        }
        if first {
            self.pending.entry(Box::from(key)).or_default().push(id);
        }
        if self.is_serializable(id) {
            self.ssi.note_write(id);
            let pairs: Vec<(TxnId, TxnId)> = self
                .ssi
                .readers_of(key)
                .into_iter()
                .map(|r| (r, id))
                .collect();
            self.edges(id, &pairs)?;
        }
        Ok(Step::Done(()))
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
    pub fn rollback_to(&mut self, id: TxnId, savepoint: u32) -> Result<(), TxnError> {
        let txn = match self.txns.get_mut(&id) {
            Some(t) if !matches!(t.state, State::Committing(_)) => t,
            _ => return Err(TxnError::NoSuchTxn),
        };
        let Some(pos) = txn.savepoints.iter().position(|(d, _)| *d == savepoint) else {
            return Err(TxnError::NoSuchTxn);
        };
        let (depth, len) = txn.savepoints[pos];
        txn.savepoints.truncate(pos + 1);
        txn.depth = depth + 1;
        let dropped = txn.writes.truncate(len);
        let locked: Vec<Box<[u8]>> = txn.locked.iter().cloned().collect();
        for key in &locked {
            self.locks.release(key, id, Some(depth), &mut self.woken);
        }
        let txn = self.txns.get_mut(&id).expect("present");
        for key in locked {
            if !self.locks.holds(&key, id) {
                txn.locked.remove(&key);
            }
        }
        for key in &dropped {
            self.unpend(key, id);
        }
        Ok(())
    }

    /// `RELEASE SAVEPOINT`: forgets it and every later one; its writes and locks stay.
    pub fn release(&mut self, id: TxnId, savepoint: u32) -> Result<(), TxnError> {
        let txn = self.active(id)?;
        let Some(pos) = txn.savepoints.iter().position(|(d, _)| *d == savepoint) else {
            return Err(TxnError::NoSuchTxn);
        };
        txn.savepoints.truncate(pos);
        Ok(())
    }
}
