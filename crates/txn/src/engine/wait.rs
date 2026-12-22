//! Waits: the queue a transaction stands in, readers behind a commit on its way, deadlocks.

use std::ops::Bound;

use pscale_clock::Timestamp;

use super::Engine;
use crate::txn::State;
use crate::{LockMode, Step, TxnError, TxnId};

impl Engine {
    /// Takes `id` out of the queue it waits in, if any: the caller gave the wait up.
    pub fn cancel_wait(&mut self, id: TxnId) {
        if let Some((key, _)) = self.txns.get_mut(&id).and_then(|t| t.waiting.take()) {
            self.locks.dequeue(&key, id, false, &mut self.woken);
        }
    }

    /// `id` waits for `mode` on `key`, which `blocker` keeps from it, and for nothing else.
    pub(super) fn wait_for<T>(
        &mut self,
        id: TxnId,
        key: &[u8],
        mode: LockMode,
        blocker: TxnId,
    ) -> Step<T> {
        let txn = self.txns.get_mut(&id).expect("active");
        if txn.waiting.as_ref().is_some_and(|(k, _)| **k != *key) {
            self.cancel_wait(id);
        }
        self.locks.enqueue(key, id, mode);
        let txn = self.txns.get_mut(&id).expect("active");
        txn.waiting = Some((Box::from(key), mode));
        Step::Wait(blocker)
    }

    /// `id` got `mode` on `key`: it no longer waits, for it or for what it asked before.
    pub(super) fn stop_waiting(&mut self, id: TxnId, key: &[u8], mode: LockMode) {
        let txn = self.txns.get_mut(&id).expect("active");
        if let Some((k, m)) = txn.waiting.take() {
            let granted = *k == *key && m == mode;
            self.locks.dequeue(&k, id, granted, &mut self.woken);
        }
    }

    /// `id` writes `key` no more: it committed or gave the write up.
    pub(super) fn unpend(&mut self, key: &[u8], id: TxnId) {
        if !self.insert_waits.is_empty() {
            let told = self.insert_waits.remove(key);
            self.woken.extend(told.into_iter().flatten());
        }
        if let Some(writers) = self.pending.get_mut(key) {
            writers.retain(|w| *w != id);
            if writers.is_empty() {
                self.pending.remove(key);
            }
        }
    }

    /// A committing writer of `key` at or below `ts` that a reader must wait for.
    pub(super) fn committing_below(&self, writers: &[TxnId], ts: Timestamp) -> Option<TxnId> {
        writers
            .iter()
            .copied()
            .find(|w| match self.txns.get(w).map(|t| &t.state) {
                Some(State::Committing(r)) => r.commit_ts <= ts,
                _ => false,
            })
    }

    /// A committing writer of a key in the range at or below `ts`, not `id`: found among the
    /// records in the log, whose writes are in key order, not among every buffered key.
    pub(super) fn committing_in(
        &self,
        id: TxnId,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        ts: Timestamp,
    ) -> Option<TxnId> {
        self.committing.iter().copied().find(|w| {
            let Some(State::Committing(r)) = self.txns.get(w).map(|t| &t.state) else {
                return false;
            };
            if *w == id || r.commit_ts > ts {
                return false;
            }
            let at = r.writes.partition_point(|(k, _)| match start {
                Bound::Included(s) => **k < *s,
                Bound::Excluded(s) => **k <= *s,
                Bound::Unbounded => false,
            });
            r.writes.get(at).is_some_and(|(k, _)| match end {
                Bound::Included(e) => **k <= *e,
                Bound::Excluded(e) => **k < *e,
                Bound::Unbounded => true,
            })
        })
    }

    pub(super) fn wait_for_commit<T>(&mut self, id: TxnId, writer: TxnId) -> Step<T> {
        let readers = self.read_waits.entry(writer).or_default();
        if !readers.contains(&id) {
            readers.push(id);
        }
        Step::Wait(writer)
    }

    /// Called when a waiter's `deadlock_timeout` expires: if its wait closes
    /// a cycle, it fails with `40P01`, as the waiter does in Postgres.
    pub fn check_deadlock(&mut self, id: TxnId) -> Result<(), TxnError> {
        let Some((key, mode)) = self.txns.get(&id).and_then(|t| t.waiting.clone()) else {
            return Ok(());
        };
        let mut stack: Vec<TxnId> = self.locks.blockers(&key, id, mode).collect();
        let mut seen: Vec<TxnId> = Vec::new();
        while let Some(t) = stack.pop() {
            if t == id {
                return Err(self.fail(id, TxnError::Deadlock));
            }
            if seen.contains(&t) {
                continue;
            }
            seen.push(t);
            if let Some((k, m)) = self.txns.get(&t).and_then(|x| x.waiting.as_ref()) {
                stack.extend(self.locks.blockers(k, t, *m));
            }
        }
        Ok(())
    }
}
