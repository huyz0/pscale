//! The engine: one per group leader, single-threaded and sans-I/O.

use std::collections::BTreeMap;
use std::ops::Bound;

use pscale_bucket::{ApplyError, Memtable};
use pscale_clock::{Hlc, Timestamp};
use pscale_sim::{Clock, SimTime};

use crate::lock::LockTable;
use crate::ssi::Ssi;
use crate::txn::{State, Txn};
use crate::{BeginOptions, CommitLog, CommitRecord, Isolation, LockMode, Step, TxnError, TxnId};

/// The engine's limits, settings of the database or cluster.
#[derive(Clone, Copy, Debug)]
pub struct Settings {
    /// `txn.max_write_bytes`: a buffered write set past it fails with `54000`.
    pub max_write_bytes: usize,
    /// SIREAD state budget for the leader; past it, `53200`.
    pub siread_budget: usize,
    /// The HLC's `max_offset` (OQ-7).
    pub max_offset: std::time::Duration,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            max_write_bytes: 256 << 20,
            siread_budget: 64 << 20,
            max_offset: std::time::Duration::from_millis(10),
        }
    }
}

/// A row lock's outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowLock {
    /// Locked; the row is as the statement's snapshot saw it.
    Locked,
    /// READ COMMITTED: locked, but a concurrent transaction committed a
    /// newer version; re-check it ([`Engine::read_latest`]).
    Changed,
    /// READ COMMITTED: a concurrent transaction deleted the row; skip it.
    Deleted,
    /// `SKIP LOCKED` met a conflicting lock.
    Skipped,
}

/// A commit's outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Commit {
    /// Read-only: committed at once.
    Done(Timestamp),
    /// The record is in the log; committed when [`Engine::on_durable`] says so.
    Pending(Timestamp),
    /// The transaction had failed: `COMMIT` of a failed transaction is a rollback, as in Postgres.
    RolledBack,
}

mod log;
mod object;
mod read;
mod row;
mod view;
mod write;

pub use read::LatestReader;
pub use row::{Current, Insert};
pub use view::View;

struct Now(SimTime);

impl Clock for Now {
    fn now(&self) -> SimTime {
        self.0
    }
}

/// One group leader's transactions over one memtable.
#[derive(Debug)]
pub struct Engine {
    settings: Settings,
    hlc: Hlc,
    now: SimTime,
    memtable: Memtable,
    locks: LockTable,
    ssi: Ssi,
    txns: BTreeMap<TxnId, Txn>,
    next_id: TxnId,
    /// Keys with a buffered write, by writer, until the writer ends.
    pending: BTreeMap<Box<[u8]>, Vec<TxnId>>,
    /// Readers waiting for a committing writer, by writer.
    read_waits: BTreeMap<TxnId, Vec<TxnId>>,
    woken: Vec<TxnId>,
    /// Rows moved to another key by commits some open transaction may not have seen.
    moves: row::Moves,
    /// Views kept beyond their statement, by snapshot ([`Engine::pin`]).
    pins: BTreeMap<Timestamp, u32>,
}

impl Engine {
    /// An engine whose clock never issues a timestamp at or below `floor`
    /// (a new leader's lease expiry, the highest timestamp recovered).
    pub fn new(settings: Settings, floor: Timestamp) -> Self {
        let mut hlc = Hlc::new(settings.max_offset);
        hlc.raise_floor(floor);
        Engine {
            settings,
            hlc,
            now: SimTime::ZERO,
            memtable: Memtable::new(),
            locks: LockTable::default(),
            ssi: Ssi::new(settings.siread_budget),
            txns: BTreeMap::new(),
            next_id: 1,
            pending: BTreeMap::new(),
            read_waits: BTreeMap::new(),
            woken: Vec::new(),
            moves: row::Moves::default(),
            pins: BTreeMap::new(),
        }
    }

    /// Physical time for the clock; the caller advances it before operations.
    pub fn advance(&mut self, now: SimTime) {
        self.now = self.now.max(now);
    }

    /// The committed data.
    pub fn memtable(&self) -> &Memtable {
        &self.memtable
    }

    /// Replays a durable record, for a new leader rebuilding from the log.
    /// A record repeated at once (its timestamp equals each key's newest
    /// version) is accepted; one older than a key's newest version means the
    /// log is out of order, and is refused.
    pub fn replay(&mut self, record: &CommitRecord) -> Result<(), ApplyError> {
        self.raise_floor(record.commit_ts);
        for (key, value) in &record.writes {
            self.replay_write(key, record.commit_ts, value.as_deref())?;
        }
        Ok(())
    }

    pub(crate) fn raise_floor(&mut self, ts: Timestamp) {
        self.hlc.raise_floor(ts);
    }

    /// One replayed write: a repeat of the key's newest version is accepted.
    pub(crate) fn replay_write(
        &mut self,
        key: &[u8],
        ts: Timestamp,
        value: Option<&[u8]>,
    ) -> Result<(), ApplyError> {
        match self.memtable.apply(key, ts, value) {
            Err(ApplyError::OutOfOrder { ts, newest }) if ts == newest => Ok(()),
            r => r,
        }
    }

    /// Open transactions, for tests and metrics.
    pub fn open(&self) -> usize {
        self.txns.len()
    }

    /// SIREAD bytes held, for tests and metrics.
    pub fn siread_bytes(&self) -> usize {
        self.ssi.bytes()
    }

    /// Serializable transactions SSI still tracks, committed ones included.
    pub fn ssi_tracked(&self) -> usize {
        self.ssi.tracked()
    }

    /// Transactions whose blocked operation may now proceed, in wake order.
    pub fn take_woken(&mut self) -> Vec<TxnId> {
        let mut out: Vec<TxnId> = Vec::new();
        for id in self.woken.drain(..) {
            if !out.contains(&id) && self.txns.contains_key(&id) {
                out.push(id);
            }
        }
        out
    }

    /// Starts a transaction.
    pub fn begin(&mut self, opts: BeginOptions) -> TxnId {
        let id = self.next_id;
        self.next_id += 1;
        self.txns.insert(id, Txn::new(opts));
        id
    }

    /// The session's `deadlock_timeout` for `id`.
    pub fn deadlock_timeout(&self, id: TxnId) -> Option<std::time::Duration> {
        self.txns.get(&id).map(|t| t.opts.deadlock_timeout)
    }

    /// Starts a statement: READ COMMITTED takes a fresh snapshot at its next read.
    pub fn statement(&mut self, id: TxnId) -> Result<(), TxnError> {
        let txn = self.active(id)?;
        if txn.opts.isolation == Isolation::ReadCommitted {
            txn.snapshot = None;
        }
        Ok(())
    }

    fn active(&mut self, id: TxnId) -> Result<&mut Txn, TxnError> {
        let doomed = self.ssi.is_doomed(id);
        match self.txns.get(&id).map(|t| &t.state) {
            None => return Err(TxnError::NoSuchTxn),
            Some(State::Failed) => return Err(TxnError::InFailedTransaction),
            Some(State::Committing(_)) => return Err(TxnError::NoSuchTxn),
            Some(State::Active) => {}
        }
        if doomed {
            return Err(self.fail(id, TxnError::SerializationFailure));
        }
        Ok(self.txns.get_mut(&id).expect("checked above"))
    }

    fn snapshot(&mut self, id: TxnId) -> Result<Timestamp, TxnError> {
        let now = Now(self.now);
        if let Some(s) = self.active(id)?.snapshot {
            return Ok(s);
        }
        let s = self.hlc.now(&now);
        let txn = &self.txns[&id];
        let (iso, ro) = (txn.opts.isolation, txn.opts.read_only);
        // RC re-takes its snapshot per statement; SSI never tracks it.
        if iso == Isolation::Serializable
            && !self.ssi.is_tracked(id)
            && self.ssi.register(id, s, ro).is_err()
        {
            return Err(self.fail(id, TxnError::OutOfPredicateLocks));
        }
        self.txns.get_mut(&id).expect("active").snapshot = Some(s);
        Ok(s)
    }

    fn is_serializable(&self, id: TxnId) -> bool {
        self.txns
            .get(&id)
            .is_some_and(|t| t.opts.isolation == Isolation::Serializable)
    }

    /// Marks `id` failed and returns `err`. With no savepoint the whole
    /// transaction is lost, so what it holds goes now. Under a savepoint only
    /// the innermost subtransaction is lost, as in Postgres: its writes and the
    /// locks taken after the savepoint go now, and what came before stays.
    fn fail(&mut self, id: TxnId, err: TxnError) -> TxnError {
        let Some(txn) = self.txns.get_mut(&id) else {
            return err;
        };
        txn.state = State::Failed;
        if let Some((key, _)) = txn.waiting.take() {
            self.locks.dequeue(&key, id, false, &mut self.woken);
        }
        if let Some(pos) = txn.savepoints.len().checked_sub(1) {
            self.drop_after(id, pos);
        } else {
            // It reads nothing more: its snapshot holds back no version.
            txn.snapshot = None;
            self.release_all(id);
            self.ssi.abort(id);
            self.ssi.cleanup();
            self.prune_moves();
        }
        err
    }

    /// `id` got `mode` on `key`: it no longer waits, for it or for what it asked before.
    fn stop_waiting(&mut self, id: TxnId, key: &[u8], mode: LockMode) {
        let txn = self.txns.get_mut(&id).expect("active");
        if let Some((k, m)) = txn.waiting.take() {
            let granted = *k == *key && m == mode;
            self.locks.dequeue(&k, id, granted, &mut self.woken);
        }
    }

    fn release_all(&mut self, id: TxnId) {
        let Some(txn) = self.txns.get_mut(&id) else {
            return;
        };
        let locked = std::mem::take(&mut txn.locked);
        if let Some((key, _)) = txn.waiting.take() {
            self.locks.dequeue(&key, id, false, &mut self.woken);
        }
        let written: Vec<Box<[u8]>> = txn
            .writes
            .range(Bound::Unbounded, Bound::Unbounded, usize::MAX)
            .map(|(k, _)| Box::from(k))
            .collect();
        for key in &locked {
            self.locks.release(key, id, None, &mut self.woken);
        }
        for key in &written {
            self.unpend(key, id);
        }
        if let Some(readers) = self.read_waits.remove(&id) {
            self.woken.extend(readers);
        }
    }

    fn unpend(&mut self, key: &[u8], id: TxnId) {
        if let Some(writers) = self.pending.get_mut(key) {
            writers.retain(|w| *w != id);
            if writers.is_empty() {
                self.pending.remove(key);
            }
        }
    }

    /// Records SSI edges and fails `id` if it is a victim; dooms others.
    fn edges(&mut self, id: TxnId, pairs: &[(TxnId, TxnId)]) -> Result<(), TxnError> {
        let mut me = false;
        for &(r, w) in pairs {
            match self.ssi.add_edge(r, w) {
                Ok(victims) => me |= victims.contains(&id),
                Err(_) => return Err(self.fail(id, TxnError::OutOfPredicateLocks)),
            }
        }
        if me {
            return Err(self.fail(id, TxnError::SerializationFailure));
        }
        Ok(())
    }

    /// A committing writer of `key` at or below `ts` that a reader must wait for.
    fn committing_below(&self, writers: &[TxnId], ts: Timestamp) -> Option<TxnId> {
        writers
            .iter()
            .copied()
            .find(|w| match self.txns.get(w).map(|t| &t.state) {
                Some(State::Committing(r)) => r.commit_ts <= ts,
                _ => false,
            })
    }

    fn wait_for_commit(&mut self, id: TxnId, writer: TxnId) -> Step<()> {
        let readers = self.read_waits.entry(writer).or_default();
        if !readers.contains(&id) {
            readers.push(id);
        }
        Step::Wait(writer)
    }

    /// `ROLLBACK`: ends the transaction and releases what it holds.
    pub fn rollback(&mut self, id: TxnId) -> Result<(), TxnError> {
        match self.txns.get(&id).map(|t| &t.state) {
            None | Some(State::Committing(_)) => return Err(TxnError::NoSuchTxn),
            Some(_) => {}
        }
        self.release_all(id);
        self.ssi.abort(id);
        self.txns.remove(&id);
        self.ssi.cleanup();
        self.prune_moves();
        Ok(())
    }

    /// `COMMIT`: read-only transactions commit at once; others append one
    /// record to `log` and commit when [`Engine::on_durable`] is called.
    pub fn commit(&mut self, id: TxnId, log: &mut impl CommitLog) -> Result<Commit, TxnError> {
        match self.txns.get(&id).map(|t| &t.state) {
            None | Some(State::Committing(_)) => return Err(TxnError::NoSuchTxn),
            Some(State::Failed) => {
                self.rollback(id)?;
                return Ok(Commit::RolledBack);
            }
            Some(State::Active) => {}
        }
        if self.ssi.is_doomed(id) {
            let err = self.fail(id, TxnError::SerializationFailure);
            self.rollback(id)?;
            return Err(err);
        }
        let commit_ts = self.hlc.now(&Now(self.now));
        // A doomed pivot is not ours: dooming another never fails this commit.
        let _ = self.ssi.commit(id, commit_ts);
        let txn = self.txns.get_mut(&id).expect("active");
        if txn.writes.is_empty() {
            self.release_all(id);
            self.txns.remove(&id);
            self.ssi.cleanup();
            self.prune_moves();
            return Ok(Commit::Done(commit_ts));
        }
        let writes = std::mem::take(&mut txn.writes).into_writes();
        // Keys stay pending until durable: readers at or above commit_ts wait.
        for (key, _) in &writes {
            if !self.pending.get(&**key).is_some_and(|w| w.contains(&id)) {
                self.pending.entry(key.clone()).or_default().push(id);
            }
        }
        let record = CommitRecord {
            txn: id,
            commit_ts,
            writes,
        };
        log.append(&record);
        self.txns.get_mut(&id).expect("active").state = State::Committing(record);
        Ok(Commit::Pending(commit_ts))
    }

    /// The log holds `id`'s record durably: apply it and release its locks.
    pub fn on_durable(&mut self, id: TxnId) {
        let Some(txn) = self.txns.remove(&id) else {
            return;
        };
        let State::Committing(record) = txn.state else {
            self.txns.insert(id, txn);
            return;
        };
        for (key, value) in &record.writes {
            self.memtable
                .apply(key, record.commit_ts, value.as_deref())
                .expect("one leader issues increasing commit timestamps");
            self.unpend(key, id);
        }
        self.record_moves(txn.moves, record.commit_ts);
        for key in &txn.locked {
            self.locks.release(key, id, None, &mut self.woken);
        }
        if let Some(readers) = self.read_waits.remove(&id) {
            self.woken.extend(readers);
        }
        self.ssi.cleanup();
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

/// Whether a key range is empty or inverted.
pub(crate) fn is_empty_range(start: Bound<&[u8]>, end: Bound<&[u8]>) -> bool {
    use Bound::{Excluded, Included, Unbounded};
    match (start, end) {
        (Unbounded, _) | (_, Unbounded) => false,
        (Included(s), Included(e)) => s > e,
        (Included(s) | Excluded(s), Excluded(e)) | (Excluded(s), Included(e)) => s >= e,
    }
}

fn bounds_or_empty<'a>(
    start: Bound<&'a [u8]>,
    end: Bound<&'a [u8]>,
) -> (Bound<&'a [u8]>, Bound<&'a [u8]>) {
    if is_empty_range(start, end) {
        let none: &[u8] = &[];
        (Bound::Included(none), Bound::Excluded(none))
    } else {
        (start, end)
    }
}
