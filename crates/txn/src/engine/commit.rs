//! `COMMIT` in one group: one record, applied once it is durable.

use pscale_bucket::ApplyError;
use pscale_clock::Timestamp;

use super::{Commit, Engine, Now};
use crate::txn::{Move, State, Txn};
use crate::{CommitLog, CommitRecord, Isolation, TxnError, TxnId, Write};

impl Engine {
    /// `COMMIT`: read-only transactions commit at once; others append one
    /// record to `log` and commit when [`Engine::on_durable`] is called.
    pub fn commit(&mut self, id: TxnId, log: &mut impl CommitLog) -> Result<Commit, TxnError> {
        if !self.may_commit(id)? {
            return Ok(Commit::RolledBack);
        }
        let commit_ts = self.hlc.now(&Now(self.now));
        // A doomed pivot is not ours: dooming another never fails this commit.
        let _ = self.ssi.commit(id, commit_ts);
        if self.txns[&id].writes.is_empty() {
            self.release_all(id);
            self.remove(id);
            self.ssi.cleanup();
            self.prune_moves();
            return Ok(Commit::Done(commit_ts));
        }
        let writes = self.take_writes(id);
        let record = CommitRecord {
            txn: id,
            commit_ts,
            writes,
        };
        log.append(&record);
        self.txns.get_mut(&id).expect("active").state = State::Committing(record);
        self.committing.insert(id);
        Ok(Commit::Pending(commit_ts))
    }

    /// Whether `id` may go to the log: false if it had failed, and is rolled back now. It is too
    /// on an error.
    pub(super) fn may_commit(&mut self, id: TxnId) -> Result<bool, TxnError> {
        match self.txns.get(&id).map(|t| &t.state) {
            Some(State::Active) => {}
            Some(State::Failed) => {
                self.rollback(id)?;
                return Ok(false);
            }
            _ => return Err(TxnError::NoSuchTxn),
        }
        let refused = if self.ssi.is_doomed(id) || self.meets_doubt(id) {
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

    /// The writes of `id`, for its record. Their keys stay pending until its outcome: readers at
    /// or above its timestamp wait.
    pub(super) fn take_writes(&mut self, id: TxnId) -> Vec<Write> {
        let txn = self.txns.get_mut(&id).expect("active");
        let writes = std::mem::take(&mut txn.writes).into_writes();
        for (key, _) in &writes {
            if !self.pending.get(&**key).is_some_and(|w| w.contains(&id)) {
                self.pending.entry(key.clone()).or_default().push(id);
            }
        }
        writes
    }

    /// The log holds `id`'s record durably: apply it and release its locks.
    pub fn on_durable(&mut self, id: TxnId) {
        let committing = self.txns.get(&id).map(|t| &t.state);
        if !matches!(committing, Some(State::Committing(_))) {
            return;
        }
        let mut txn = self.remove(id).expect("just seen");
        let State::Committing(record) = std::mem::replace(&mut txn.state, State::Failed) else {
            unreachable!("it is committing")
        };
        let moves = std::mem::take(&mut txn.moves);
        self.finish(id, &txn, &record.writes, moves, record.commit_ts)
            .expect("one leader issues increasing commit timestamps");
        self.ssi.cleanup();
    }

    /// `txn`, taken out of the open ones, committed at `ts`: applies its writes, releases its
    /// locks and wakes who waited.
    pub(super) fn finish(
        &mut self,
        id: TxnId,
        txn: &Txn,
        writes: &[Write],
        moves: Vec<Move>,
        ts: Timestamp,
    ) -> Result<(), ApplyError> {
        for (key, value) in writes {
            self.apply(key, ts, value.as_deref())?;
            self.unpend(key, id);
        }
        self.record_moves(moves, ts);
        for key in &txn.locked {
            if !self.locks.release(key, id, None, &mut self.woken) {
                continue;
            }
            // Not only who is next: whoever has its answer now need not wait for the row.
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
            self.woken.extend(self.locks.waiting(key).filter(told));
        }
        self.woken
            .extend(self.read_waits.remove(&id).unwrap_or_default());
        Ok(())
    }

    /// `txn`, taken out of the open ones, will never commit: releases its locks and wakes who
    /// waited.
    pub(super) fn give_up(&mut self, id: TxnId, txn: &Txn) {
        for (key, _) in txn.state.logged().map_or(&[][..], |(_, writes)| writes) {
            self.unpend(key, id);
        }
        for key in &txn.locked {
            self.locks.release(key, id, None, &mut self.woken);
        }
        self.woken
            .extend(self.read_waits.remove(&id).unwrap_or_default());
    }
}
