//! The crate's error type.

use std::fmt;

/// What can go wrong building or reading an SST.
#[derive(Debug)]
pub enum Error {
    /// A section's CRC32C does not match: the bytes were damaged in storage or in transit.
    Checksum,
    /// The bytes do not decode as this format; the reason names what failed.
    Corrupt(&'static str),
    /// The writer was given entries out of order, or a `(key, ts)` twice.
    OutOfOrder,
    /// An input exceeds a bound of the format; the reason names it.
    TooLarge(&'static str),
    /// The range reader failed.
    Read(Box<dyn std::error::Error + Send + Sync>),
    /// The writer's sink failed.
    Write(std::io::Error),
    /// The database's key is revoked, disabled or unknown: its data cannot be read or written.
    Revoked(u64),
    /// A sealed section failed to open (wrong key, moved or forged bytes) or failed to seal.
    Crypto,
    /// A caller broke an internal contract (a buffer too short for its use): a bug, which says
    /// nothing about the bytes being read.
    Internal(&'static str),
    /// A file just written does not hold what was put in it, or a merge's sums do not add up: a fault of
    /// the processor, the memory or this code. The reason names what differs. Nothing of it may be installed.
    Unsound(&'static str),
    /// A manifest edit no longer applies: the set changed since the job read it (another
    /// compaction replaced an input), or the edit would break L0's order.
    Stale(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Checksum => f.write_str("sst: checksum mismatch"),
            Error::Corrupt(why) => write!(f, "sst: corrupt: {why}"),
            Error::OutOfOrder => f.write_str("sst: entries out of order or repeated"),
            Error::TooLarge(what) => write!(f, "sst: too large: {what}"),
            Error::Read(e) => write!(f, "sst: range read failed: {e}"),
            Error::Write(e) => write!(f, "sst: write failed: {e}"),
            Error::Revoked(db) => write!(f, "sst: key of database {db} is unavailable"),
            Error::Crypto => f.write_str("sst: a sealed section failed to open"),
            Error::Internal(why) => write!(f, "sst: internal: {why}"),
            Error::Unsound(why) => write!(f, "sst: a file was written wrong: {why}"),
            Error::Stale(why) => write!(f, "sst: stale manifest edit: {why}"),
        }
    }
}

impl std::error::Error for Error {}

/// The crate's result type.
pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_variant_names_itself() {
        let io = std::io::Error::other("disk");
        let all = [
            Error::Checksum,
            Error::Corrupt("x"),
            Error::OutOfOrder,
            Error::TooLarge("key"),
            Error::Read(Box::new(std::io::Error::other("net"))),
            Error::Write(io),
            Error::Revoked(9),
            Error::Internal("short"),
            Error::Crypto,
            Error::Unsound("sum"),
            Error::Stale("gone"),
        ];
        let text: Vec<String> = all.iter().map(|e| e.to_string()).collect();
        assert!(text.iter().all(|t| t.starts_with("sst: ")));
        assert!(text[4].contains("net") && text[5].contains("disk"));
    }
}
