//! Transaction errors, each with the SQLSTATE Postgres raises for it.

use std::fmt;

/// Why an operation failed. Every variant but [`TxnError::NoSuchTxn`],
/// [`TxnError::NoSuchSavepoint`] and [`TxnError::SnapshotTooOld`] leaves the transaction failed until
/// `ROLLBACK`, or until `ROLLBACK TO` a savepoint taken before the error, as
/// in Postgres.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TxnError {
    /// `40001`: a concurrent change, an SSI dangerous structure, or a
    /// leader change.
    SerializationFailure,
    /// `40001`: the row to change was deleted since the transaction's snapshot.
    ConcurrentDelete,
    /// `40001`: the row to lock is in another partition since the statement's view, which nobody follows.
    MovedAway,
    /// `40001`: a snapshot of another group is older than what this one can still check. Nothing
    /// changed: a READ COMMITTED statement that did nothing yet may take a newer one.
    SnapshotTooOld,
    /// `40P01`: this waiter closed a cycle of lock waits.
    Deadlock,
    /// `55P03`: `NOWAIT` met a conflicting lock.
    LockNotAvailable,
    /// `54000`: the buffered write set passed `max_write_bytes`.
    WriteSetTooLarge,
    /// `54000`: a key over 8 KiB or a value over 1 MiB.
    RowTooLarge,
    /// `53200`: SIREAD state passed its budget.
    OutOfPredicateLocks,
    /// `53200`: the node's data in memory is at `max_memory_bytes`, or its committed part at
    /// `memtable_max_bytes`; reads go on.
    OutOfMemory,
    /// `53000`: the group's log is at its uncommitted bound; retry later.
    LogBackpressure,
    /// `25006`: a write or a row lock in a `READ ONLY` transaction.
    ReadOnlyTransaction,
    /// `0A000`: SERIALIZABLE over several groups.
    SerializableAcrossGroups,
    /// `54000`: a transaction over more groups than one record may name.
    TooManyGroups,
    /// `58000`: a commit of a database spread over groups on a node whose clock's error is not
    /// known.
    ClockUnbounded,
    /// `58000`: a snapshot, or this group's clock, further ahead of this node's time than right
    /// clocks can be.
    ClockTooFar,
    /// `25P02`: the transaction already failed; only a rollback is accepted.
    InFailedTransaction,
    /// No such open transaction on this leader.
    NoSuchTxn,
    /// `3B001`: `ROLLBACK TO` or `RELEASE` of a savepoint that does not exist.
    NoSuchSavepoint,
}

impl TxnError {
    /// The Postgres SQLSTATE.
    pub fn sqlstate(self) -> &'static str {
        match self {
            TxnError::SerializationFailure
            | TxnError::ConcurrentDelete
            | TxnError::MovedAway
            | TxnError::SnapshotTooOld => "40001",
            TxnError::Deadlock => "40P01",
            TxnError::LockNotAvailable => "55P03",
            TxnError::WriteSetTooLarge => "54000",
            TxnError::RowTooLarge => "54000",
            TxnError::TooManyGroups => "54000",
            TxnError::OutOfPredicateLocks => "53200",
            TxnError::OutOfMemory => "53200",
            TxnError::LogBackpressure => "53000",
            TxnError::ReadOnlyTransaction => "25006",
            TxnError::SerializableAcrossGroups => "0A000",
            TxnError::ClockUnbounded | TxnError::ClockTooFar => "58000",
            TxnError::InFailedTransaction => "25P02",
            TxnError::NoSuchTxn => "25P01",
            TxnError::NoSuchSavepoint => "3B001",
        }
    }
}

impl TxnError {
    /// What went wrong, without the SQLSTATE.
    pub fn message(self) -> &'static str {
        match self {
            TxnError::SerializationFailure => "could not serialize access",
            TxnError::ConcurrentDelete => "could not serialize access due to concurrent delete",
            TxnError::MovedAway => {
                "tuple to be locked was already moved to another partition due to concurrent update"
            }
            TxnError::SnapshotTooOld => "could not serialize access: snapshot too old",
            TxnError::Deadlock => "deadlock detected",
            TxnError::LockNotAvailable => "could not obtain lock on row",
            TxnError::WriteSetTooLarge => "transaction write set exceeds max_write_bytes",
            TxnError::RowTooLarge => "row is too big: maximum key size 8 kB, maximum size 1 MB",
            TxnError::OutOfPredicateLocks => "out of shared memory for predicate locks",
            TxnError::OutOfMemory => "out of memory for new data",
            TxnError::LogBackpressure => "the commit log is full; retry the transaction",
            TxnError::ReadOnlyTransaction => "cannot write or lock rows in a read-only transaction",
            TxnError::SerializableAcrossGroups => {
                "SERIALIZABLE is not supported for a transaction over several groups"
            }
            TxnError::TooManyGroups => "transaction spans too many groups: at most 64",
            TxnError::ClockUnbounded => "this node does not know how wrong its clock may be",
            TxnError::ClockTooFar => "a node's clock is wrong by more than max_offset",
            TxnError::InFailedTransaction => {
                "current transaction is aborted, commands ignored until end of transaction block"
            }
            TxnError::NoSuchTxn => "there is no transaction in progress",
            TxnError::NoSuchSavepoint => "savepoint does not exist",
        }
    }
}

impl fmt::Display for TxnError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.message(), self.sqlstate())
    }
}

impl std::error::Error for TxnError {}
