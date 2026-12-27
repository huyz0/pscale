//! The engine: one per group leader, single-threaded and sans-I/O.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;

use pscale_bucket::{ApplyError, Parts};
use pscale_clock::{Hlc, Timestamp};
use pscale_sim::{Clock, SimTime};

use crate::keys::Keys;
use crate::ssi::Ssi;
use crate::txn::{State, Txn, WriteSet};
use crate::{BeginOptions, CommitRecord, Isolation, TxnError, TxnId, Write};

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
    /// `txn.snapshot_keep`: how long versions, moved rows and compaction horizons are kept for
    /// snapshots of other groups that this one has not seen yet (decision OQ-65), while memory
    /// allows; nothing before a spread database is first read or written here.
    pub snapshot_keep: std::time::Duration,
    /// Whether the server has other groups, whose transactions may reach this one.
    pub several_groups: bool,
    /// `txn.participant_timeout`: how long a part of a transaction over several groups lives
    /// without its session's node naming it, and how long its coordinator waits for the others.
    pub participant_timeout: std::time::Duration,
    /// `storage.dead_rows_noted`: a scan that passes so many deleted rows or old versions in a row has
    /// later ones go around them (decision OQ-110). 0: none does.
    pub dead_rows_noted: u32,
    /// Seeds the hash of the keys in use. It must be random and secret: whoever knows it can choose
    /// keys that collide and slow every session of the node down.
    pub key_seed: u128,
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
            snapshot_keep: std::time::Duration::ZERO,
            several_groups: false,
            participant_timeout: std::time::Duration::from_secs(10),
            dead_rows_noted: 64,
            // Any but 0, under which the keys of one table collide.
            key_seed: 0x243F_6A88_85A3_08D3_1319_8A2E_0370_7344,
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

mod commit;
mod data;
mod filled;
mod gone;
mod log;
mod memory;
mod object;
mod prepared;
mod read;
mod refer;
mod row;
mod rows;
mod scan;
mod serial;
mod settle;
mod shared;
mod snapshot;
mod storage;
mod tail;
mod tap;
mod view;
mod wait;
mod write;

pub use data::{Base, Known, Layout, Memory};
pub use filled::{Laid, Looked};
pub use prepared::{Parts as TxnParts, Standing};
pub use read::LatestReader;
pub use refer::{ROW_FOLLOWS, Referred, row_behind};
pub use row::{Current, Insert};
pub use rows::{IfHeld, RowOp, RowOps, RowsStop};
pub use serial::{INDEX_PREFIX, Stake};
pub use settle::{SPREAD, is_spread};
pub use shared::Count;
pub use view::View;
pub(crate) use wait::Behind;
pub use wait::Chain;
pub use write::fits;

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
    /// Who locks, waits for and writes each key.
    keys: Keys,
    ssi: Ssi,
    txns: BTreeMap<TxnId, Txn>,
    next_id: TxnId,
    /// Waits begun so far.
    waits: u32,
    /// Readers waiting for a committing writer, by writer.
    read_waits: BTreeMap<TxnId, Vec<TxnId>>,
    woken: Vec<TxnId>,
    /// Rows moved to another key by commits some open transaction may not have seen.
    moves: row::Moves,
    /// Views kept beyond their statement, by snapshot and whether it holds memory
    /// ([`Engine::pin`]).
    pins: BTreeMap<(Timestamp, bool), u32>,
    /// Transactions whose commit or prepare is in the log and whose outcome is not known.
    committing: BTreeSet<TxnId>,
    /// Those of them with keys that have no place among [`Engine::keys`] ([`Engine::write_fresh`]).
    unplaced: BTreeSet<TxnId>,
    /// Those of them that prepared for other groups, by name.
    doubt: prepared::Doubt,
    /// Commits not to be shown yet.
    settle: settle::Settle,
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
            keys: Keys::new(settings.key_seed),
            ssi: Ssi::new(settings.siread_budget),
            txns: BTreeMap::new(),
            next_id: 1,
            waits: 0,
            read_waits: BTreeMap::new(),
            woken: Vec::new(),
            moves: row::Moves::default(),
            pins: BTreeMap::new(),
            committing: BTreeSet::new(),
            unplaced: BTreeSet::new(),
            doubt: prepared::Doubt::default(),
            settle: settle::Settle::default(),
            buffered: 0,
        }
    }

    /// Physical time for the clock; the caller advances it before operations. Its error is not
    /// known: a database spread over groups takes no write until [`Engine::advance_within`].
    pub fn advance(&mut self, now: SimTime) {
        self.now = self.now.max(now);
        self.unbounded();
    }

    /// The time it was last told.
    pub(crate) fn time(&self) -> SimTime {
        self.now
    }

    /// [`Settings::participant_timeout`].
    pub fn participant_timeout(&self) -> std::time::Duration {
        self.settings.participant_timeout
    }

    /// Whether the session may still go on with `id` or end it.
    pub(crate) fn is_open(&self, id: TxnId) -> bool {
        self.txns.get(&id).is_some_and(|t| t.state.is_open())
    }

    /// Whether `id` is open and has not failed.
    pub(crate) fn is_active(&self, id: TxnId) -> bool {
        let txn = self.txns.get(&id);
        txn.is_some_and(|t| matches!(t.state, State::Active))
    }

    /// How many keys open transactions lock, wait for or write, for tests and metrics.
    pub fn keys_in_use(&self) -> usize {
        self.keys.len()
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
        self.replay_filled(record.commit_ts, &record.filled)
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
        // The record of a one-group commit does not say which rows moved.
        self.moves.forget(ts);
        if Self::is_spread(key) {
            self.note_spread(ts);
        }
        match self.apply(Box::from(key), ts, value.map(Box::from)) {
            Err(ApplyError::OutOfOrder { ts, newest }) if ts == newest => Ok(()),
            r => r,
        }
    }

    /// One committed write.
    fn apply(
        &mut self,
        key: Box<[u8]>,
        ts: Timestamp,
        value: Option<Box<[u8]>>,
    ) -> Result<(), ApplyError> {
        self.note_first(&key);
        self.data.apply(key, ts, value)
    }

    /// One commit's writes, in key order.
    fn apply_all(&mut self, ts: Timestamp, writes: Vec<Write>) -> Result<(), ApplyError> {
        debug_assert!(writes.is_sorted_by(|a, b| a.0 < b.0));
        let (Some((first, _)), Some((last, _))) = (writes.first(), writes.last()) else {
            return Ok(());
        };
        if self
            .data
            .is_one(Bound::Included(first), Bound::Included(last))
        {
            self.note_first(first);
            return self.data.apply_sorted(ts, writes);
        }
        let mut writes = writes.into_iter();
        writes.try_for_each(|(key, value)| self.apply(key, ts, value))
    }

    /// Notes the time if a write of `key` is the first of its bucket's active part.
    fn note_first(&mut self, key: &[u8]) {
        let bucket = self.data.of_mut(key);
        if bucket.parts.active().versions() == 0 {
            bucket.since = self.now;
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
            Some(State::Active) => {}
            Some(_) => return Err(TxnError::NoSuchTxn),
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
        let opts = self.txns[&id].opts;
        let across = self.is_bounded();
        let s = match opts.spread.filter(|_| across) {
            Some(db) => self.newest_snapshot(id, db),
            None => self.hlc.now(&now),
        };
        // RC re-takes its snapshot per statement; SSI never tracks it.
        if self.is_ssi(id)
            && !self.ssi.is_tracked(id)
            && self.ssi.register(id, s, opts.read_only).is_err()
        {
            return Err(self.fail(id, TxnError::OutOfPredicateLocks));
        }
        self.txns.get_mut(&id).expect("active").snapshot = Some(s);
        Ok(s)
    }

    /// Whether SSI tracks `id`. In a spread database [`Engine::remembers`] is for that level.
    fn is_ssi(&self, id: TxnId) -> bool {
        let opts = self.txns.get(&id).map(|t| &t.opts);
        opts.is_some_and(|o| o.isolation == Isolation::Serializable && o.spread.is_none())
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
        self.cancel_wait(id);
        let txn = self.txns.get_mut(&id).expect("failed above");
        if let Some(pos) = txn.savepoints.len().checked_sub(1) {
            self.drop_after(id, pos);
        } else {
            // It reads nothing more: its snapshot holds back no version.
            txn.snapshot = None;
            self.release_all(id);
            let txn = self.txns.get_mut(&id).expect("failed above");
            txn.writes = WriteSet::default();
            txn.moves.clear();
            txn.reads = None;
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
        let touched = std::mem::take(&mut txn.touched);
        self.cancel_wait(id);
        self.leave(id, &touched);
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
        if !self.txns.get(&id).is_some_and(|t| t.state.is_open()) {
            return Err(TxnError::NoSuchTxn);
        }
        self.release_all(id);
        self.ssi.abort(id);
        self.remove(id);
        self.ssi.cleanup();
        self.prune_moves();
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

pub(crate) fn bounds_or_empty<'a>(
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
