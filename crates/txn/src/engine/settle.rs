//! The commit wait (decision OQ-65): a commit of a database spread over groups is neither answered
//! nor shown until every clock is past its timestamp. Then a transaction that begins anywhere
//! after someone saw it has a later snapshot. It is in memory at once, on every node at the same
//! place in the log; on the leader its keys stay locked and pending, so whoever asks waits.

use std::collections::BTreeSet;

use pscale_clock::{Bounds, Timestamp};
use pscale_sim::SimTime;

use super::Engine;
use crate::txn::{Settling, State, Txn};
use crate::{BeginOptions, Isolation, TxnError, TxnId, Write};

/// Commits that wait for the clocks.
#[derive(Debug, Default)]
pub(super) struct Settle {
    /// The databases spread over groups.
    spread: BTreeSet<u64>,
    /// What every clock is past, as far as was ever known.
    earliest: Option<SimTime>,
    /// This node's error is known now.
    bounded: bool,
    waiting: BTreeSet<(Timestamp, TxnId)>,
    /// One-group commits past their wait, to be answered.
    done: Vec<TxnId>,
    /// The newest commit of a spread database applied here, by whichever leader.
    newest: Timestamp,
}

impl Settle {
    fn is_past(&self, ts: Timestamp) -> bool {
        // A clock reads whole microseconds.
        let micros = self.earliest.map(|e| e.as_nanos() / 1_000);
        micros.is_some_and(|m| m > ts.micros())
    }

    pub(super) fn note(&mut self, ts: Timestamp) {
        self.newest = self.newest.max(ts);
    }

    #[inline]
    pub(super) fn unbounded(&mut self) {
        self.bounded = false;
    }

    pub(super) fn step_down(&mut self) {
        self.waiting.clear();
        self.done.clear();
    }
}

/// Whose key it is.
fn db_of(key: &[u8]) -> Option<u64> {
    key.first_chunk().map(|b| u64::from_be_bytes(*b))
}

impl Engine {
    /// Physical time by a clock whose error is known. True time is within `b`.
    pub fn advance_within(&mut self, b: Bounds) {
        self.advance(b.latest);
        self.settle.bounded = true;
        self.settle.earliest = self.settle.earliest.max(Some(b.earliest));
        while let Some(&(ts, id)) = self.settle.waiting.first() {
            if !self.settle.is_past(ts) {
                break;
            }
            self.settle.waiting.pop_first();
            self.settled(id);
        }
    }

    /// Whether this node knows how wrong its clock may be.
    pub(crate) fn is_bounded(&self) -> bool {
        self.settle.bounded
    }

    /// A new leader's clock starts above every snapshot of a spread database that an earlier one
    /// served: each was at most twice the largest error ahead of true time.
    pub(crate) fn lead(&mut self) {
        if !self.settle.spread.is_empty() {
            self.raise_floor(self.ahead(20));
        }
    }

    /// `tenths` of `max_offset` past this node's time.
    pub(super) fn ahead(&self, tenths: u32) -> Timestamp {
        let to = self.time() + self.settings.max_offset * tenths / 10;
        Timestamp::from_parts(to.as_nanos() / 1_000, 0)
    }

    /// Says whether database `db` is spread over several groups: before the log is applied, since
    /// what is applied decides when a new leader may serve.
    pub fn set_spread(&mut self, db: u64, spread: bool) {
        if spread {
            self.settle.spread.insert(db);
        } else {
            self.settle.spread.remove(&db);
        }
    }

    /// `key` was in a transaction over several groups.
    pub(super) fn note_spread(&mut self, key: &[u8]) {
        self.settle.spread.extend(db_of(key));
    }

    /// Whether `key` is of a spread database.
    #[inline]
    pub(super) fn is_spread(&self, key: &[u8]) -> bool {
        !self.settle.spread.is_empty()
            && db_of(key).is_some_and(|db| self.settle.spread.contains(&db))
    }

    /// Refuses `writes` of a spread database on a node whose clock's error is not known: nobody
    /// could say when such a commit may be shown.
    pub(super) fn check_clock(&self, id: TxnId) -> Result<(), TxnError> {
        if self.settle.spread.is_empty() || self.settle.bounded {
            return Ok(());
        }
        let txn = &self.txns[&id];
        match txn.writes.first_key().is_some_and(|k| self.is_spread(k)) {
            true => Err(TxnError::ClockUnbounded),
            false => Ok(()),
        }
    }

    /// Notes a commit at `ts` that wrote or locked `key`; whether it has to wait on this leader:
    /// if its database is spread. A lock let go shows a commit as much as a row does.
    #[inline]
    pub(super) fn note_commit(&mut self, key: Option<&[u8]>, ts: Timestamp) -> bool {
        let spread = key.is_some_and(|k| self.is_spread(k));
        spread && {
            self.settle.note(ts);
            !self.settle.is_past(ts)
        }
    }

    /// Whether every commit of a spread database that is applied here may be shown: a new leader
    /// does not know which its predecessor still held back.
    pub(crate) fn is_settled(&self) -> bool {
        self.settle.newest == Timestamp::ZERO || self.settle.is_past(self.settle.newest)
    }

    /// Whether every clock is past `ts`.
    pub(crate) fn is_past(&self, ts: Timestamp) -> bool {
        self.settle.is_past(ts)
    }

    /// `id`, whose `writes` are applied at `ts`, waits with everything it holds; `answer`: its
    /// client waits too.
    pub(super) fn hold_back(
        &mut self,
        id: TxnId,
        locked: BTreeSet<Box<[u8]>>,
        charged: usize,
        writes: Vec<Write>,
        ts: Timestamp,
        answer: bool,
    ) {
        let mut txn = Txn::new(BeginOptions::new(Isolation::ReadCommitted));
        (txn.locked, txn.charged) = (locked, charged);
        txn.state = State::Settling(Box::new(Settling { ts, writes, answer }));
        self.buffered += charged;
        self.committing.insert(id);
        self.txns.insert(id, txn);
        self.settle.waiting.insert((ts, id));
    }

    /// `id` may be shown.
    fn settled(&mut self, id: TxnId) {
        let Some(txn) = self.remove(id) else {
            return;
        };
        if let State::Settling(s) = txn.state {
            let Settling { ts, writes, answer } = *s;
            for (key, _) in &writes {
                self.unpend(key, id);
            }
            self.let_go(id, &txn.locked, &writes, ts);
            self.settle.done.extend(answer.then_some(id));
        }
    }

    /// One-group commits to answer since the last call: [`Engine::on_durable`] said not yet.
    pub fn take_settled(&mut self) -> std::vec::Drain<'_, TxnId> {
        self.settle.done.drain(..)
    }

    /// The transaction that committed a write of `key` which may not be shown yet.
    #[inline]
    pub(super) fn settling_writer(&self, key: &[u8]) -> Option<TxnId> {
        if self.settle.waiting.is_empty() {
            return None;
        }
        let writers = self.pending.get(key)?;
        writers.iter().copied().find(|w| {
            let state = self.txns.get(w).map(|t| &t.state);
            matches!(state, Some(State::Settling(_)))
        })
    }
}
