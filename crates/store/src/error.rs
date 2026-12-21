//! What an operation on the store can fail with, each with its SQLSTATE.

use std::fmt;

use pscale_txn::TxnError;

/// Why an operation failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreError {
    /// The engine refused or failed it.
    Txn(TxnError),
    /// `55P03`: waited longer than `lock_timeout`.
    LockTimeout,
    /// `57P03`: the group does not serve now (its lease lapsed, another leader).
    NotServing,
    /// `08007`: the group stopped leading while this transaction committed; it may have.
    Unknown,
    /// `58030`: the log failed or the engine broke. The process must restart and replay.
    Stopped,
}

impl StoreError {
    /// The Postgres SQLSTATE.
    pub fn sqlstate(self) -> &'static str {
        match self {
            // A session holds its transaction, so only a lost leadership ends it.
            StoreError::Txn(TxnError::NoSuchTxn) => "40001",
            StoreError::Txn(e) => e.sqlstate(),
            StoreError::LockTimeout => "55P03",
            StoreError::NotServing => "57P03",
            StoreError::Unknown => "08007",
            StoreError::Stopped => "58030",
        }
    }
}

impl From<TxnError> for StoreError {
    fn from(e: TxnError) -> Self {
        StoreError::Txn(e)
    }
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::Txn(TxnError::NoSuchTxn) => {
                f.write_str("could not serialize access due to a leader change")
            }
            StoreError::Txn(e) => write!(f, "{e}"),
            StoreError::LockTimeout => f.write_str("canceling statement due to lock timeout"),
            StoreError::NotServing => f.write_str("the database system is not accepting queries"),
            StoreError::Unknown => f.write_str("the outcome of the commit is unknown"),
            StoreError::Stopped => f.write_str("the transaction log failed"),
        }
    }
}

impl std::error::Error for StoreError {}
