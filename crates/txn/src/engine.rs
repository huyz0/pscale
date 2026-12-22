//! The engine: one per group leader, single-threaded and sans-I/O.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;

use pscale_bucket::{ApplyError, Parts};
use pscale_clock::{Hlc, Timestamp};
use pscale_sim::{Clock, SimTime};

use crate::lock::LockTable;
use crate::ssi::Ssi;
use crate::txn::{State, Txn, WriteSet};
use crate::{BeginOptions, CommitLog, CommitRecord, Isolation, TxnError, TxnId};

/// The engine's limits, settings of the database or cluster.
#[derive(Clone, Copy, Debug)]
pub struct Settings {
    /// `txn.max_write_bytes`: a buffered write set past it fails with `54000`.
    pub max_write_bytes: usize,
    /// `txn.max_memory_bytes`: past this much committed data, moved rows and buffered writes and
    /// locks of every transaction together, a write or a lock fails with `53200`.
    pub max_memory_bytes: usize,
    /// SIREAD state budget for the leader; past it, `53200`.
    pub siread_budget: usize,
    /// The HLC's `max_offset` (OQ-7).
    pub max_offset: std::time::Duration,
    /// `storage.memtable_max_bytes`: past this much committed data in memory, folds waiting
    /// included, a commit with writes fails with `53200`. Data that is never folded has no such
    /// bound of its own.
    pub memtable_max_bytes: usize,
    /// `storage.fold_bytes`: a bucket is folded once this much was committed to it.
    pub fold_bytes: usize,
    /// `storage.fold_age`: and once its oldest commit is this old.
    pub fold_age: std::time::Duration,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            max_write_bytes: 256 << 20,
            max_memory_bytes: 4 << 30,
            siread_budget: 64 << 20,
            max_offset: std::time::Duration::from_millis(10),
            memtable_max_bytes: 256 << 20,
            fold_bytes: 64 << 20,
            fold_age: std::time::Duration::from_secs(15 * 60),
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

mod data;
mod log;
mod memory;
mod object;
mod read;
mod row;
mod scan;
mod shared;
mod storage;
mod view;
mod wait;
mod write;

pub use data::{Base, Known, Layout, Memory};
pub use read::LatestReader;
pub use row::{Current, Insert};
pub use view::View;

struct Now(SimTime);

impl Clock for Now {
    fn now(&self) -> SimTime {
        self.0
    }
}

/// One group leader's transactions over its buckets' data.
#[derive(Debug)]
pub struct Engine {
    settings: Settings,
    hlc: Hlc,
    now: SimTime,
    data: data::Data,
    locks: LockTable,
    ssi: Ssi,
    txns: BTreeMap<TxnId, Txn>,
    next_id: TxnId,
    /// Keys with a buffered write, by writer, until the writer ends.
    pending: BTreeMap<Box<[u8]>, Vec<TxnId>>,
    /// Unique inserts waiting for a key's writer, by key: they hear of its end whoever is next
    /// in the row's queue, since the key may be taken then.
    insert_waits: BTreeMap<Box<[u8]>, Vec<TxnId>>,
    /// Readers waiting for a committing writer, by writer.
    read_waits: BTreeMap<TxnId, Vec<TxnId>>,
    woken: Vec<TxnId>,
    /// Rows moved to another key by commits some open transaction may not have seen.
    moves: row::Moves,
    /// Views kept beyond their statement, by snapshot and whether it holds memory
    /// ([`Engine::pin`]).
    pins: BTreeMap<(Timestamp, bool), u32>,
    /// Transactions whose record is in the log, not yet durable.
    committing: BTreeSet<TxnId>,
    /// Bytes every transaction together holds in writes and locks, records in the log included.
    buffered: usize,
}

impl Engine {
    /// An engine whose clock never issues a timestamp at or below `floor`
    /// (a new leader's lease expiry, the highest timestamp recovered). Its data stays in memory.
    pub fn new(settings: Settings, floor: Timestamp) -> Self {
        Self::build(settings, floor, &Layout::default(), false)
    }

    /// An engine whose buckets have files behind their memory (decision OQ-58).
    pub fn with_files(settings: Settings, floor: Timestamp, layout: &Layout) -> Self {
        Self::build(settings, floor, layout, true)
    }

    fn build(settings: Settings, floor: Timestamp, layout: &Layout, stored: bool) -> Self {
        let mut hlc = Hlc::new(settings.max_offset);
        hlc.raise_floor(floor);
        Engine {
            settings,
            hlc,
            now: SimTime::ZERO,
            data: data::Data::new(layout, stored),
            locks: LockTable::default(),
            ssi: Ssi::new(settings.siread_budget),
            txns: BTreeMap::new(),
            next_id: 1,
            pending: BTreeMap::new(),
            insert_waits: BTreeMap::new(),
            read_waits: BTreeMap::new(),
            woken: Vec::new(),
            moves: row::Moves::default(),
            pins: BTreeMap::new(),
            committing: BTreeSet::new(),
            buffered: 0,
        }
    }

    /// Physical time for the clock; the caller advances it before operations.
    pub fn advance(&mut self, now: SimTime) {
        self.now = self.now.max(now);
    }

    /// The first bucket's committed data in memory, for tests and metrics.
    pub fn memory(&self) -> &Parts {
        &self.data.all()[0].parts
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
        match self.apply(key, ts, value) {
            Err(ApplyError::OutOfOrder { ts, newest }) if ts == newest => Ok(()),
            r => r,
        }
    }

    /// One committed write.
    fn apply(&mut self, key: &[u8], ts: Timestamp, value: Option<&[u8]>) -> Result<(), ApplyError> {
        let bucket = self.data.of_mut(key);
        if bucket.parts.active().versions() == 0 {
            bucket.since = self.now;
        }
        self.data.apply(key, ts, value)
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
        let (mut seen, txns) = (BTreeSet::new(), &self.txns);
        let new = |id: &TxnId| txns.contains_key(id) && seen.insert(*id);
        self.woken.drain(..).filter(new).collect()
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
            let txn = self.txns.get_mut(&id).expect("failed above");
            txn.writes = WriteSet::default();
            txn.moves.clear();
            txn.lock_bytes = 0;
            self.recharge(id);
            self.ssi.abort(id);
            self.ssi.cleanup();
            self.prune_moves();
        }
        err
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

    /// `ROLLBACK`: ends the transaction and releases what it holds.
    pub fn rollback(&mut self, id: TxnId) -> Result<(), TxnError> {
        match self.txns.get(&id).map(|t| &t.state) {
            None | Some(State::Committing(_)) => return Err(TxnError::NoSuchTxn),
            Some(_) => {}
        }
        self.release_all(id);
        self.ssi.abort(id);
        self.remove(id);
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
        if self.memory_is_full() && !self.txns[&id].writes.is_empty() {
            let err = self.fail(id, TxnError::OutOfMemory);
            self.rollback(id)?;
            return Err(err);
        }
        let commit_ts = self.hlc.now(&Now(self.now));
        // A doomed pivot is not ours: dooming another never fails this commit.
        let _ = self.ssi.commit(id, commit_ts);
        let txn = self.txns.get_mut(&id).expect("active");
        if txn.writes.is_empty() {
            self.release_all(id);
            self.remove(id);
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
        self.committing.insert(id);
        Ok(Commit::Pending(commit_ts))
    }

    /// The log holds `id`'s record durably: apply it and release its locks.
    pub fn on_durable(&mut self, id: TxnId) {
        if !self.committing.contains(&id) {
            return;
        }
        let Some(txn) = self.remove(id) else {
            return;
        };
        let State::Committing(record) = txn.state else {
            unreachable!("it is committing")
        };
        for (key, value) in &record.writes {
            self.apply(key, record.commit_ts, value.as_deref())
                .expect("one leader issues increasing commit timestamps");
            self.unpend(key, id);
        }
        self.record_moves(txn.moves, record.commit_ts);
        for key in &txn.locked {
            if !self.locks.release(key, id, None, &mut self.woken) {
                continue;
            }
            // Not only who is next: whoever has its answer now need not wait for the row.
            let writes = &record.writes;
            let Ok(at) = writes.binary_search_by(|(k, _)| (**k).cmp(key)) else {
                continue;
            };
            let (gone, txns) = (
                writes[at].1.is_none() || self.moves.left(key, record.commit_ts),
                &self.txns,
            );
            let told = |t: &TxnId| {
                let level = txns.get(t).map(|t| t.opts.isolation);
                gone || level.is_some_and(|l| l >= Isolation::RepeatableRead)
            };
            self.woken.extend(self.locks.waiting(key).filter(told));
        }
        if let Some(readers) = self.read_waits.remove(&id) {
            self.woken.extend(readers);
        }
        self.ssi.cleanup();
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
