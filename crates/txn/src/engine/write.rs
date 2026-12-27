//! Row locks, writes and savepoints.

/// Bytes charged per locked key on top of the key, against `max_write_bytes`.
pub(super) const LOCK_OVERHEAD: usize = 48;

/// The largest key and value a file takes (docs/design/storage-format.md).
const MAX_KEY: usize = 8 << 10;
const MAX_VALUE: usize = 1 << 20;

/// Whether a row is of a size that a write takes; else it fails with [`TxnError::RowTooLarge`].
pub fn fits(key: &[u8], value: Option<&[u8]>) -> bool {
    is_size(key.len(), value.map_or(0, <[u8]>::len))
}

/// [`fits`] of a key and a value of so many bytes.
pub(super) fn is_size(key: usize, value: usize) -> bool {
    key <= MAX_KEY && value <= MAX_VALUE
}

use super::Engine;
use super::serial::read_key;
use crate::keys::KeyId;
use crate::ssi::Tests;
use crate::txn::State;
use crate::{Isolation, LockMode, RowLock, Sought, Step, TxnError, TxnId, WaitPolicy};

impl Engine {
    /// Takes a row lock (`SELECT ... FOR ...`).
    pub fn lock_row(
        &mut self,
        id: TxnId,
        key: &[u8],
        mode: LockMode,
        policy: WaitPolicy,
    ) -> Result<Step<RowLock>, TxnError> {
        Ok(match self.acquire(id, key, mode, policy, false)? {
            Step::Wait(w) => Step::Wait(w),
            Step::Done((outcome, _)) => Step::Done(outcome),
        })
    }

    /// [`Engine::lock_row`], with the locked key's place.
    fn acquire(
        &mut self,
        id: TxnId,
        key: &[u8],
        mode: LockMode,
        policy: WaitPolicy,
        for_write: bool,
    ) -> Result<Step<(RowLock, Option<KeyId>)>, TxnError> {
        // Its snapshot need not hold memory, so a newer version could go unseen ([`View`]).
        self.writable(id)?;
        let ts = self.snapshot(id)?;
        let look = self.keys.look(key);
        let slot = look.id.map(|at| &self.keys[at]);
        if let Some(w) = slot.and_then(|s| self.settling_writer(s.writers())) {
            return match policy {
                WaitPolicy::NoWait => Err(self.fail(id, TxnError::LockNotAvailable)),
                WaitPolicy::SkipLocked => Ok(Step::Done((RowLock::Skipped, None))),
                WaitPolicy::Block => Ok(self.wait_for_commit(id, w)),
            };
        }
        let txn = &self.txns[&id];
        let newest = self.data.newest_held(key).filter(|v| v.ts > ts);
        let mut outcome = RowLock::Locked;
        if let Some(newest) = newest
            && self.own_newest(id, slot, key).is_none()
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
            return Ok(Step::Done((outcome, None)));
        }
        let blocker = slot.and_then(|s| s.locks.row_blocker(id, mode));
        let at = self.keys.enter_at(key, look);
        if let Some(blocker) = blocker {
            return match policy {
                WaitPolicy::NoWait => Err(self.fail(id, TxnError::LockNotAvailable)),
                WaitPolicy::SkipLocked => Ok(Step::Done((RowLock::Skipped, None))),
                WaitPolicy::Block => Ok(self.wait_for(id, at, mode, blocker)),
            };
        }
        self.stop_waiting(id, at, mode);
        self.hold(id, at, mode)?;
        Ok(Step::Done((outcome, Some(at))))
    }

    /// Grants `mode` on `key` to `id`, which nothing blocks, and charges it.
    pub(super) fn hold(&mut self, id: TxnId, key: KeyId, mode: LockMode) -> Result<(), TxnError> {
        let txn = self.txns.get_mut(&id).expect("active");
        let slot = &mut self.keys[key];
        let known = slot.is_touched_by(id);
        if slot.locks.grant(id, mode, txn.depth) {
            if !known {
                txn.touched.push(key);
            }
            txn.lock_bytes += LOCK_OVERHEAD + slot.key().len();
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
        let at = match self.acquire(id, key, mode, WaitPolicy::Block, true)? {
            Step::Wait(w) => return Ok(Step::Wait(w)),
            Step::Done((_, at)) => at.expect("a write skips no row and waits for a deleted one"),
        };
        self.check_size(id, key, value)?;
        self.put(id, at, key, value)?;
        Ok(Step::Done(()))
    }

    /// Refuses a write no file could hold.
    pub(super) fn check_size(
        &mut self,
        id: TxnId,
        key: &[u8],
        value: Option<&[u8]>,
    ) -> Result<(), TxnError> {
        if !fits(key, value) {
            return Err(self.fail(id, TxnError::RowTooLarge));
        }
        Ok(())
    }

    /// Buffers a write of `key`, whose place is `at`, once its size is checked and its conflicts
    /// are decided, with SSI's edges from its readers.
    pub(super) fn put(
        &mut self,
        id: TxnId,
        at: KeyId,
        key: &[u8],
        value: Option<&[u8]>,
    ) -> Result<(), TxnError> {
        let txn = self.txns.get_mut(&id).expect("active");
        let slot = &mut self.keys[at];
        if !slot.is_touched_by(id) {
            txn.touched.push(at);
        }
        let prev = slot.write(id, txn.writes.next());
        let prev = prev.or_else(|| txn.writes.fresh(key));
        txn.writes.put(at, prev, key, value);
        self.charge(id)?;
        if self.is_ssi(id) {
            self.ssi.note_write(id);
            let mut tests = Tests::new();
            self.conflict_in(id, key, |s| value.is_some_and(|v| tests.finds(s, v)))?;
        }
        Ok(())
    }

    /// SSI's edges to serializable `id` from every reader of `key`; `finds` says whether a search finds
    /// what is written there.
    pub(super) fn conflict_in(
        &mut self,
        id: TxnId,
        key: &[u8],
        finds: impl FnMut(&Sought) -> bool,
    ) -> Result<(), TxnError> {
        let readers = self.ssi.readers_of(key, finds);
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
    /// write set, gives up the dropped keys and releases the locks taken deeper
    /// than the savepoint, waking their waiters. Postgres does this when the
    /// subtransaction aborts, which is at the error, not at `ROLLBACK TO`.
    pub(super) fn drop_after(&mut self, id: TxnId, pos: usize) {
        let remembers = self.remembers(id);
        let Some(txn) = self.txns.get_mut(&id) else {
            return;
        };
        let (depth, len) = txn.savepoints[pos];
        self.ssi.undo_drops(id, len);
        let kept = txn.moves.partition_point(|(at, _, _)| *at <= len);
        for (_, old, new) in txn.moves.drain(kept..) {
            txn.lock_bytes -= super::row::move_bytes(&old, new.as_deref());
        }
        for &key in &txn.touched {
            let slot = &mut self.keys[key];
            let held = slot.locks.holds(id);
            slot.locks.release(id, Some(depth), &mut self.woken);
            if held && !slot.locks.holds(id) {
                txn.lock_bytes -= LOCK_OVERHEAD + slot.key().len();
                let wrote = slot.write_of(id);
                if remembers && wrote.is_some_and(|at| txn.writes.get_at(at, len).is_none()) {
                    // An `INSERT` told that nobody had it, which its write no longer keeps so. Who
                    // writes past the snapshot (`write_derived`) takes no lock and was told nothing.
                    read_key(txn.reads.get_or_insert_default(), slot.key());
                }
            }
        }
        txn.writes.truncate(len, |key, prev| match prev {
            Some(at) => _ = self.keys[key].write(id, at),
            None => self.keys[key].unwrite(id, &mut self.woken),
        });
        txn.touched.retain(|&key| {
            let stays = self.keys[key].is_touched_by(id);
            if !stays {
                self.keys.tidy(key);
            }
            stays
        });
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
