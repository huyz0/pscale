//! `COMMIT` in one group: one record, applied once it is durable.

use pscale_bucket::ApplyError;
use pscale_clock::Timestamp;

use super::{Commit, Engine, Now};
use crate::keys::KeyId;
use crate::txn::{State, Txn};
use crate::{CommitLog, CommitRecord, Filled, Isolation, TxnError, TxnId, Write};

impl Engine {
    /// `COMMIT`: read-only transactions commit at once; others append one
    /// record to `log` and commit when [`Engine::on_durable`] is called.
    pub fn commit(&mut self, id: TxnId, log: &mut impl CommitLog) -> Result<Commit, TxnError> {
        if !self.may_commit(id, false)? {
            return Ok(Commit::RolledBack);
        }
        let commit_ts = self.hlc.now(&Now(self.now));
        // A doomed pivot is not ours: dooming another never fails this commit.
        let _ = self.ssi.commit(id, commit_ts);
        let fresh = self.txns[&id].writes.has_fresh();
        let (writes, filled) = self.take_writes(id);
        if writes.is_empty() && filled.is_empty() {
            self.release_all(id);
            self.remove(id);
            self.ssi.cleanup();
            self.prune_moves();
            return Ok(Commit::Done(commit_ts));
        }
        let record = CommitRecord {
            txn: id,
            commit_ts,
            writes,
            filled,
        };
        log.append(&record);
        self.txns.get_mut(&id).expect("active").state = State::Committing(record);
        self.committing.insert(id);
        if fresh {
            self.unplaced.insert(id);
        }
        Ok(Commit::Pending(commit_ts))
    }

    /// Whether `id` may go to the log: false if it had failed, and is rolled back now. It is too
    /// on an error.
    #[inline]
    pub(super) fn may_commit(&mut self, id: TxnId, part: bool) -> Result<bool, TxnError> {
        let (state, serial) = match self.txns.get(&id) {
            Some(t) => (&t.state, t.is_serial() || t.drops),
            None => return Err(TxnError::NoSuchTxn),
        };
        match state {
            State::Active => {}
            State::Failed => {
                self.rollback(id)?;
                return Ok(false);
            }
            _ => return Err(TxnError::NoSuchTxn),
        }
        let refused = if let Err(e) = self.check_clock(id) {
            e
        } else if self.ssi.is_doomed(id)
            || self.doubted_by(id).is_some()
            || (serial && self.is_overtaken(id, part))
        {
            TxnError::SerializationFailure
        } else if self.memory_is_full() && !self.txns[&id].writes.is_empty() {
            TxnError::OutOfMemory
        } else {
            return Ok(true);
        };
        let err = self.fail(id, refused);
        self.rollback(id)?;
        Err(err)
    }

    /// The writes of `id`, for its record. It waits for nothing any more: a place that it left in a queue, as
    /// [`Engine::run_rows`] may, would keep others from the key for good. Their keys stay pending, as [`Engine::put`] made them, until
    /// its outcome: readers at or above its timestamp wait.
    #[inline]
    pub(super) fn take_writes(&mut self, id: TxnId) -> (Vec<Write>, Filled) {
        self.cancel_wait(id);
        let txn = self.txns.get_mut(&id).expect("active");
        std::mem::take(&mut txn.writes).into_writes()
    }

    /// The log holds `id`'s record durably: apply it and release its locks. True if its client
    /// may hear of it; else [`Engine::take_settled`] says when (a spread database's commit wait).
    pub fn on_durable(&mut self, id: TxnId) -> bool {
        let committing = self.txns.get(&id).map(|t| &t.state);
        if !matches!(committing, Some(State::Committing(_))) {
            return false;
        }
        let txn = self.remove(id).expect("just seen");
        let State::Committing(record) = txn.state else {
            unreachable!("it is committing")
        };
        let ts = record.commit_ts;
        let waits = self.note_commit(record.first_key(), ts);
        self.record_moves(txn.moves, ts);
        let held = (txn.touched, txn.charged);
        debug_assert!(
            !waits || record.filled.is_empty(),
            "nobody would find its rows"
        );
        self.land(id, held, record.writes, ts, waits.then_some(true))
            .and_then(|()| self.apply_filled(ts, &record.filled))
            .expect("one leader issues increasing commit timestamps");
        self.ssi.cleanup();
        !waits
    }

    /// `id`, taken out of the open ones, committed `writes` at `ts`, its moves recorded: applies
    /// them, and releases the keys it `touched` and was `charged` for. If its commit must wait
    /// for the clocks it holds on to them: `waits` says then whether its client is to be told.
    #[inline]
    pub(super) fn land(
        &mut self,
        id: TxnId,
        (touched, charged): (Vec<KeyId>, usize),
        writes: Vec<Write>,
        ts: Timestamp,
        waits: Option<bool>,
    ) -> Result<(), ApplyError> {
        if let Some(answer) = waits {
            for (key, value) in &writes {
                self.apply(key.clone(), ts, value.clone())?;
            }
            self.hold_back(id, touched, charged, writes, ts, answer);
            return Ok(());
        }
        // First, since it looks at the writes, which then move into memory; whom it wakes looks
        // after both.
        self.let_go(id, &touched, &writes, ts);
        self.apply_all(ts, writes)
    }

    /// `id`, taken out of the open ones, committed `writes` at `ts`: releases the keys it
    /// `touched` and wakes who waited.
    #[inline]
    pub(super) fn let_go(&mut self, id: TxnId, touched: &[KeyId], writes: &[Write], ts: Timestamp) {
        for &at in touched {
            let slot = &mut self.keys[at];
            slot.unwrite(id, &mut self.woken);
            if !slot.locks.release(id, None, &mut self.woken) {
                self.keys.tidy(at);
                continue;
            }
            // Not only who is next: whoever has its answer now need not wait for the row.
            let key = slot.key();
            let Ok(at) = writes.binary_search_by(|(k, _)| (**k).cmp(key)) else {
                continue;
            };
            let (gone, txns) = (
                writes[at].1.is_none() || self.moves.left(key, ts),
                &self.txns,
            );
            let told = |t: &TxnId| {
                let level = txns.get(t).map(|t| t.opts.isolation);
                gone || level.is_some_and(|l| l >= Isolation::RepeatableRead)
            };
            self.woken.extend(slot.locks.waiting().filter(told));
        }
        self.woken
            .extend(self.read_waits.remove(&id).unwrap_or_default());
    }

    /// `txn`, taken out of the open ones, will never commit: releases its locks and wakes who
    /// waited.
    pub(super) fn give_up(&mut self, id: TxnId, txn: &Txn) {
        self.leave(id, &txn.touched);
    }
}
