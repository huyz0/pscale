//! Transactions on a group leader: snapshots, row locks, Postgres's SSI and
//! one-phase commit, as one single-threaded, sans-I/O engine.
//!
//! Design: docs/design/acid.md §2.1 and §4, decisions OQ-16 and OQ-44.
//! The engine never blocks: an operation that must wait returns
//! [`Step::Wait`] naming the transaction it waits for, and the engine lists
//! whom a release wakes ([`Engine::take_woken`]); the caller retries a woken
//! operation. A commit is one [`CommitRecord`] through a [`CommitLog`],
//! applied to the memtable when the caller reports it durable.

mod engine;
mod error;
mod filled;
mod keys;
mod lock;
mod reads;
mod record;
mod replica;
mod ssi;
mod txn;
pub mod wire;

use std::time::Duration;

use pscale_clock::Timestamp;

pub use engine::{
    Base, Chain, Commit, Count, Current, Engine, INDEX_PREFIX, IfHeld, Insert, Known, Laid,
    LatestReader, Layout, Looked, Memory, ROW_FOLLOWS, Referred, RowLock, RowOp, RowOps, RowsStop,
    SPREAD, Settings, Stake, Standing, TxnParts, View, fits, is_spread, row_behind,
};
pub use error::TxnError;
pub use filled::Filled;
pub use lock::{LockMode, WaitPolicy};
pub use reads::{MAX_READ_BYTES, Reads};
pub use record::{Branch, MAX_GROUPS, MovedRow, Outcome, Prepare, RecordError, Serial};
pub use replica::{Message, Place, Probe, Replica, ReplicaHost, Say, Seek, Seeker, TxnName, Way};
pub use ssi::Sought;

/// A transaction's id on its leader.
pub type TxnId = u64;

/// Postgres's isolation levels. `READ UNCOMMITTED` is READ COMMITTED, as in Postgres.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Isolation {
    /// A fresh snapshot per statement; a changed row is re-checked.
    ReadCommitted,
    /// Snapshot isolation; a concurrent change fails with `40001`.
    RepeatableRead,
    /// Postgres's SSI.
    Serializable,
}

/// How a transaction starts.
#[derive(Clone, Copy, Debug)]
pub struct BeginOptions {
    /// The isolation level.
    pub isolation: Isolation,
    /// `READ ONLY`: writes and row locks are refused, and SSI's read-only rule applies. For the
    /// whole of the transaction: below SERIALIZABLE its snapshot keeps no memory from being
    /// folded away, so it cannot become read-write.
    pub read_only: bool,
    /// The session's `deadlock_timeout`: how long a wait lasts before the
    /// caller asks [`Engine::check_deadlock`].
    pub deadlock_timeout: Duration,
    /// The database spread over groups that it is of: it may have parts in others, so its snapshots
    /// are the clock's latest time, which every group takes, not this group's clock, which can be ahead.
    pub spread: Option<u64>,
}

impl BeginOptions {
    /// Read-write at `isolation`, with Postgres's default 1 s `deadlock_timeout`.
    pub fn new(isolation: Isolation) -> Self {
        BeginOptions {
            isolation,
            read_only: false,
            deadlock_timeout: Duration::from_secs(1),
            spread: None,
        }
    }
}

/// An operation's result: done, or blocked behind another transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step<T> {
    /// Finished.
    Done(T),
    /// Blocked until this transaction releases or finishes; retry when woken.
    Wait(TxnId),
}

impl<T> Step<T> {
    /// Changes the value.
    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> Step<U> {
        match self {
            Step::Done(v) => Step::Done(f(v)),
            Step::Wait(w) => Step::Wait(w),
        }
    }

    /// The value, if done.
    pub fn done(self) -> Option<T> {
        match self {
            Step::Done(v) => Some(v),
            Step::Wait(_) => None,
        }
    }
}

pub use pscale_bucket::{Added, Sheet, SheetWriter, Write};

/// A transaction's buffered writes, logged as one record at commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitRecord {
    /// The transaction.
    pub txn: TxnId,
    /// Its commit timestamp.
    pub commit_ts: Timestamp,
    /// The final write per key, in key order; `None` deletes.
    pub writes: Vec<Write>,
    /// Rows written in whole sheets, under other keys than those of `writes`.
    pub filled: Filled,
}

/// The group's log: the txlog in production, a fake in tests.
pub trait CommitLog {
    /// Starts appending `record`; the caller later reports it durable
    /// through [`Engine::on_durable`].
    fn append(&mut self, record: &CommitRecord);
}
