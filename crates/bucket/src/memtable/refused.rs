//! Why the memtable refuses a version.

use std::fmt;

use pscale_clock::Timestamp;

/// A version the memtable refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApplyError {
    /// A version at or below the key's newest: the log was applied out of order.
    OutOfOrder {
        /// The timestamp offered.
        ts: Timestamp,
        /// The key's newest version.
        newest: Timestamp,
    },
    /// [`Timestamp::MAX`] is the read-everything snapshot, never a commit.
    ReservedTimestamp,
}

impl fmt::Display for ApplyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ApplyError::OutOfOrder { ts, newest } => {
                write!(
                    f,
                    "version at {ts} is not above the key's newest at {newest}"
                )
            }
            ApplyError::ReservedTimestamp => write!(f, "Timestamp::MAX is not a commit timestamp"),
        }
    }
}

impl std::error::Error for ApplyError {}
