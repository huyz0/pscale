//! The commit wait (decision OQ-65): a commit of a database spread over groups is neither answered
//! nor shown until every clock is past its timestamp. Then a transaction that begins anywhere
//! after someone saw it has a later snapshot. It is in memory at once, on every node at the same
//! place in the log; on the leader its keys stay locked and pending, so whoever asks waits.

use std::collections::BTreeSet;

use pscale_clock::{Bounds, Timestamp};
use pscale_sim::SimTime;

use super::Engine;
use crate::keys::{KeyId, Writer};
use crate::txn::{Settling, State, Txn};
use crate::{BeginOptions, Isolation, TxnError, TxnId, Write};

/// The bit of a database's id that says it is spread over groups. An id says so to every replica of
/// every group before there is a row or a record of the database to read (decision OQ-69).
pub const SPREAD: u64 = 1 << 47;

/// Whether database `db` is spread over groups.
#[inline]
pub fn is_spread(db: u64) -> bool {
    db & SPREAD != 0
}

/// Commits that wait for the clocks.
#[derive(Debug, Default)]
pub(super) struct Settle {
    /// What every clock is past, as far as was ever known.
    earliest: Option<SimTime>,
    /// This node's error is known now.
    bounded: bool,
    pub(super) waiting: BTreeSet<(Timestamp, TxnId)>,
    /// One-group commits past their wait, to be answered.
    done: Vec<TxnId>,
    /// The newest commit of a spread database applied here, by whichever leader.
    newest: Timestamp,
    /// A transaction that began in another group was here.
    reached: bool,
    /// On a node whose clock's error is not known: what true time was at least, by a commit, when
    /// its clock read the second.
    seen: Option<(SimTime, SimTime)>,
}

/// How many times `max_offset` a commit of a spread database may be ahead of true time at most: 4.4 a leader's clock may be
/// ahead of its latest time where it still commits or prepares, and 1.6 that time (decision OQ-65).
const LEADS: u32 = 6;

/// How many commits, and keys of each, [`Engine::shows`] looks at.
const FEW: usize = 8;

impl Settle {
    fn is_past(&self, ts: Timestamp) -> bool {
        // A clock reads whole microseconds.
        let micros = self.earliest.map(|e| e.as_nanos() / 1_000);
        micros.is_some_and(|m| m > ts.micros())
    }

    /// What every clock is past by commits seen and the time since.
    fn guess(&self, now: SimTime) -> Option<SimTime> {
        self.seen.map(|(least, at)| least + now.since(at))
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
        self.now = self.now.max(b.latest);
        self.settle.bounded = true;
        self.past(Some(b.earliest));
    }

    /// Every clock is past `t`.
    fn past(&mut self, t: Option<SimTime>) {
        self.settle.earliest = self.settle.earliest.max(t);
        while let Some(&(ts, id)) = self.settle.waiting.first() {
            if !self.settle.is_past(ts) {
                break;
            }
            self.settle.waiting.pop_first();
            self.settled(id);
        }
    }

    /// The time comes from a clock whose error is not known. What others committed is shown all the
    /// same, only later.
    #[inline]
    pub(super) fn unbounded(&mut self) {
        self.settle.bounded = false;
        if let Some((_, at)) = &mut self.settle.seen {
            if *at == SimTime::ZERO {
                // Replayed before anyone said what time it is.
                *at = self.now;
            }
            self.past(self.settle.guess(self.now));
        }
    }

    /// A commit of a spread database is applied.
    pub(super) fn note_spread(&mut self, ts: Timestamp) {
        self.settle.newest = self.settle.newest.max(ts);
        if !self.settle.bounded {
            let ahead = (self.settings.max_offset * LEADS).as_micros() as u64;
            let least = SimTime::from_nanos(ts.micros().saturating_sub(ahead) * 1_000);
            if self.settle.guess(self.now).is_none_or(|g| g < least) {
                self.settle.seen = Some((least, self.now));
            }
        }
    }

    /// Whether this node knows how wrong its clock may be.
    pub(crate) fn is_bounded(&self) -> bool {
        self.settle.bounded
    }

    /// A new leader's clock starts above every snapshot of a spread database that an earlier one
    /// served: each was at most twice the largest error ahead of true time. It may have seen no key
    /// of one yet, so it does wherever transactions of other groups reach.
    pub(crate) fn lead(&mut self) {
        if self.settings.several_groups {
            self.raise_floor(self.ahead(20));
        }
    }

    /// `tenths` of `max_offset` past this node's time.
    pub(super) fn ahead(&self, tenths: u32) -> Timestamp {
        let to = self.time() + self.settings.max_offset * tenths / 10;
        Timestamp::from_parts(to.as_nanos() / 1_000, 0)
    }

    /// Whether `key` is of a spread database.
    #[inline]
    pub(super) fn is_spread(key: &[u8]) -> bool {
        db_of(key).is_some_and(is_spread)
    }

    /// Refuses the writes of `id` to a spread database on a node whose clock's error is not known:
    /// nobody could say when such a commit may be shown. And in a group whose clock is further ahead
    /// than right clocks put it, by a leader that had no bound: whoever waits for it would wait long.
    #[inline]
    pub(super) fn check_clock(&self, id: TxnId) -> Result<(), TxnError> {
        let first = self.txns[&id].writes.first_key();
        if !first.is_some_and(Self::is_spread) {
            Ok(())
        } else if !self.settle.bounded {
            Err(TxnError::ClockUnbounded)
        } else if self.is_far_ahead() {
            Err(TxnError::ClockTooFar)
        } else {
            Ok(())
        }
    }

    /// Whether the group's clock is ahead of what a new leader's floor and a snapshot's limit
    /// together make of right ones.
    pub(super) fn is_far_ahead(&self) -> bool {
        self.hlc.last() > self.ahead(44)
    }

    /// Notes a commit at `ts` that wrote or locked `key`; whether it has to wait on this leader:
    /// if its database is spread. A lock let go shows a commit as much as a row does.
    #[inline]
    pub(super) fn note_commit(&mut self, key: Option<&[u8]>, ts: Timestamp) -> bool {
        let spread = key.is_some_and(Self::is_spread);
        spread && {
            self.note_spread(ts);
            !self.settle.is_past(ts)
        }
    }

    /// Whether snapshots of a spread database may come here: this process has applied a commit of
    /// one, or was asked for one.
    pub(super) fn has_spread(&self) -> bool {
        self.settle.reached || self.settle.newest > Timestamp::ZERO
    }

    /// A transaction reads database `db`.
    pub(super) fn reached(&mut self, db: u64) {
        self.settle.reached |= is_spread(db);
    }

    /// Whether every commit of a spread database that is applied here may be shown: a new leader
    /// does not know which its predecessor still held back.
    pub(crate) fn is_settled(&self) -> bool {
        self.settle.newest == Timestamp::ZERO || self.settle.is_past(self.settle.newest)
    }

    /// The first commit that waits for the clocks here while its client, or whoever wants what it holds,
    /// waits for it. One behind [`FEW`] others counts as such.
    pub(crate) fn shows(&self) -> Option<Timestamp> {
        let mut waiting = self.settle.waiting.iter().enumerate();
        let first = waiting.find(|(i, (_, id))| *i >= FEW || self.is_waited_for(*id));
        first.map(|(_, (ts, _))| *ts)
    }

    fn is_waited_for(&self, id: TxnId) -> bool {
        let txn = &self.txns[&id];
        let asks = matches!(&txn.state, State::Settling(s) if s.answer);
        let wanted = |at: &KeyId| self.keys[*at].locks.waiting().next().is_some();
        asks || self.read_waits.contains_key(&id)
            || txn.touched.len() > FEW
            || txn.touched.iter().any(wanted)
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
        touched: Vec<KeyId>,
        charged: usize,
        writes: Vec<Write>,
        ts: Timestamp,
        answer: bool,
    ) {
        let mut txn = Txn::new(BeginOptions::new(Isolation::ReadCommitted));
        (txn.touched, txn.charged) = (touched, charged);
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
            self.let_go(id, &txn.touched, &writes, ts);
            self.settle.done.extend(answer.then_some(id));
        }
    }

    /// One-group commits to answer since the last call: [`Engine::on_durable`] said not yet.
    pub fn take_settled(&mut self) -> std::vec::Drain<'_, TxnId> {
        self.settle.done.drain(..)
    }

    /// The transaction that committed a write of `key` which may not be shown yet.
    #[inline]
    pub(super) fn settling_writer(&self, writers: &[Writer]) -> Option<TxnId> {
        if self.settle.waiting.is_empty() {
            return None;
        }
        writers.iter().map(|w| w.txn).find(|w| {
            let state = self.txns.get(w).map(|t| &t.state);
            matches!(state, Some(State::Settling(_)))
        })
    }
    /// Whether `id` has voted in a commit of several groups, or is committed there.
    pub(super) fn has_voted(&self, id: TxnId) -> bool {
        self.txns.get(&id).is_some_and(|t| {
            matches!(
                t.state,
                State::Preparing(_) | State::Prepared(..) | State::Settling(_)
            )
        })
    }
}
