//! What an operation on the store can fail with, each with its SQLSTATE.

use std::fmt;

use pscale_bucket::ManifestError;
use pscale_fold::FoldError;
use pscale_txn::TxnError;
use pscale_txn::wire::{Wire, put_bytes, take_bytes};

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
    /// `58030`: the object store could not be read, or what it returned.
    /// Why, in words that name no object.
    Files(&'static str),
    /// `53400`: files of a bucket it writes to wait for merges that don't come; retry later.
    Behind,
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
            StoreError::Behind => "53400",
            StoreError::Files(_) | StoreError::Stopped => "58030",
        }
    }
}

impl From<TxnError> for StoreError {
    fn from(e: TxnError) -> Self {
        StoreError::Txn(e)
    }
}

impl From<&FoldError> for StoreError {
    fn from(e: &FoldError) -> Self {
        match e {
            FoldError::Stale => StoreError::Txn(TxnError::SerializationFailure),
            FoldError::Over => StoreError::NotServing,
            e => StoreError::Files(cause(e)),
        }
    }
}

/// Every [`cause`]: one that another node names is one of these.
const CAUSES: [&str; 8] = [
    "its key is not available",
    "the object store failed",
    "their contents are damaged",
    UNSOUND,
    "an object they name is gone",
    "another node writes them, from a copy of this one's log",
    "they were replaced on every try",
    INTERNAL,
];
const UNSOUND: &str = "new ones do not hold what they should and were not kept";
const INTERNAL: &str = "internal error";

impl Wire for StoreError {
    fn put(&self, out: &mut Vec<u8>) {
        match self {
            StoreError::Txn(e) => {
                out.push(0);
                e.put(out);
            }
            StoreError::LockTimeout => out.push(1),
            StoreError::NotServing => out.push(2),
            StoreError::Unknown => out.push(3),
            StoreError::Files(why) => {
                out.push(4);
                put_bytes(why.as_bytes(), out);
            }
            StoreError::Stopped => out.push(5),
            StoreError::Behind => out.push(6),
        }
    }
    fn take(b: &mut &[u8]) -> Option<Self> {
        Some(match u8::take(b)? {
            0 => StoreError::Txn(TxnError::take(b)?),
            1 => StoreError::LockTimeout,
            2 => StoreError::NotServing,
            3 => StoreError::Unknown,
            4 => {
                let why = take_bytes(b)?;
                let known = CAUSES.iter().find(|c| c.as_bytes() == why);
                StoreError::Files(known.copied().unwrap_or(INTERNAL))
            }
            5 => StoreError::Stopped,
            6 => StoreError::Behind,
            _ => return None,
        })
    }
}

/// What an operator does about it differs: the object store, its contents, a key, or a bug.
fn cause(e: &FoldError) -> &'static str {
    use pscale_sst::Error as Sst;
    match e {
        FoldError::Sst(Sst::Revoked(_)) => "its key is not available",
        FoldError::Blob(_)
        | FoldError::Sst(Sst::Read(_))
        | FoldError::Manifest(ManifestError::Store(_) | ManifestError::Ambiguous) => {
            "the object store failed"
        }
        FoldError::Sst(Sst::Checksum | Sst::Corrupt(_) | Sst::Crypto)
        | FoldError::Manifest(ManifestError::Integrity | ManifestError::Set(_)) => {
            "their contents are damaged"
        }
        FoldError::Refused { .. } | FoldError::Sst(Sst::Unsound(_)) => UNSOUND,
        FoldError::Manifest(ManifestError::Regressed) => "an object they name is gone",
        FoldError::Manifest(ManifestError::Foreign) => {
            "another node writes them, from a copy of this one's log"
        }
        FoldError::Contended => "they were replaced on every try",
        _ => INTERNAL,
    }
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::Txn(TxnError::NoSuchTxn) => {
                f.write_str("could not serialize access due to a leader change")
            }
            StoreError::Txn(e) => f.write_str(e.message()),
            StoreError::LockTimeout => f.write_str("canceling statement due to lock timeout"),
            StoreError::NotServing => f.write_str("the database system is not accepting queries"),
            StoreError::Unknown => f.write_str("the outcome of the commit is unknown"),
            StoreError::Files(why) => write!(f, "could not read the database's files: {why}"),
            StoreError::Behind => f.write_str("too many of the database's files wait to be merged"),
            StoreError::Stopped => f.write_str("the transaction log failed"),
        }
    }
}

impl std::error::Error for StoreError {}

#[cfg(test)]
mod tests {
    use super::*;
    use pscale_blob::BlobError;
    use pscale_sst::Error as Sst;

    fn same(e: StoreError) {
        let mut b = Vec::new();
        e.put(&mut b);
        assert_eq!(StoreError::read(&b), Some(e));
    }

    #[test]
    fn errors_reach_another_node() {
        same(StoreError::Txn(TxnError::Deadlock));
        same(StoreError::LockTimeout);
        same(StoreError::Behind);
        same(StoreError::NotServing);
        same(StoreError::Unknown);
        same(StoreError::Stopped);
        let mut b = Vec::new();
        StoreError::Files("unheard of").put(&mut b);
        assert_eq!(StoreError::read(&b), Some(StoreError::Files(INTERNAL)));
        assert_eq!(StoreError::read(&[7]), None);
    }

    #[test]
    fn an_error_of_the_files_says_whose_it_is() {
        for (e, says) in [
            (FoldError::Sst(Sst::Revoked(5)), "key is not available"),
            (FoldError::Sst(Sst::Checksum), "damaged"),
            (FoldError::Blob(BlobError::Timeout), "store failed"),
            (
                FoldError::Manifest(ManifestError::Ambiguous),
                "store failed",
            ),
            (FoldError::Manifest(ManifestError::Integrity), "damaged"),
            (FoldError::Manifest(ManifestError::Regressed), "is gone"),
            (FoldError::Manifest(ManifestError::Foreign), "another node"),
            (FoldError::Contended, "on every try"),
            (FoldError::Sst(Sst::Unsound("a merge")), "not kept"),
            (
                FoldError::Refused {
                    work: pscale_bucket::manifest::Work::Merge,
                    times: 3,
                    why: Sst::Corrupt("a block"),
                },
                "not kept",
            ),
            (FoldError::Unclaimed, "internal error"),
        ] {
            let e = StoreError::from(&e);
            assert_eq!(e.sqlstate(), "58030");
            assert!(e.to_string().contains(says), "{e}");
            same(e);
        }
        let gone = StoreError::from(&FoldError::Stale);
        assert_eq!(gone.sqlstate(), "40001");
        assert_eq!(StoreError::from(&FoldError::Over), StoreError::NotServing);
    }
}
