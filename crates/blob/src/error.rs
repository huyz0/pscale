//! The one error type of every object-store call.

use std::fmt;

/// Why an object-store call failed. Cheap to clone, so one failed fetch can answer every
/// caller that waited on it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlobError {
    /// No object at the key (404).
    NotFound,
    /// A condition failed: `If-None-Match: *` on a present key, or `If-Match` on another
    /// version (412).
    PreconditionFailed,
    /// Concurrent conditional writes collided and S3 asks for a retry (409). Never success.
    Conflict,
    /// A range starts at or past the object's end (416).
    RangeNotSatisfiable,
    /// S3 asked us to slow down (503 SlowDown). Retried with backoff.
    SlowDown,
    /// A 5xx other than SlowDown. Retried with backoff.
    Server(u16),
    /// The attempt did not answer within its timeout. Retried with backoff.
    Timeout,
    /// The connection failed before a status: DNS, TLS, reset. Retried with backoff.
    Network(String),
    /// Every attempt failed; the last error is inside.
    Exhausted(Box<BlobError>),
    /// A conditional write whose outcome is unknown: an attempt failed in a way that may have
    /// taken effect, and nothing after it proved either way (the retry met 412 and the object
    /// now holds other bytes or none, or the retries ran out). Our write may be in the object's
    /// history; the caller must not take this as a refusal, and resolves it from the state it
    /// versioned (Postgres reports such a commit as `08007`).
    Ambiguous,
    /// The node's request budget had no room within the wait this priority allows.
    BudgetExhausted,
    /// Bytes failed verification (a checksum, a length, a key mismatch).
    Integrity(String),
    /// A key the store cannot hold.
    InvalidKey(String),
    /// A zero-length or overflowing range.
    InvalidRange,
    /// The store refused the request for a reason no retry fixes (403, 400, unsupported).
    Refused(String),
    /// The database's keys were revoked while the read ran: nothing was kept, and no retry
    /// can succeed until the database is readable again.
    Revoked,
    /// The node has no managed memory left for the decoded block (53200 once the wire layer
    /// maps errors): retry later or with less concurrency.
    PagesExhausted,
}

impl BlobError {
    /// Whether another attempt can succeed where this one failed.
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            Self::SlowDown | Self::Server(_) | Self::Timeout | Self::Network(_)
        )
    }

    /// Whether the request may have taken effect although no success came back: a write that
    /// failed this way is ambiguous and is resolved by reading back.
    pub fn is_ambiguous(&self) -> bool {
        matches!(self, Self::Server(_) | Self::Timeout | Self::Network(_))
    }
}

impl fmt::Display for BlobError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => f.write_str("object not found"),
            Self::PreconditionFailed => f.write_str("precondition failed"),
            Self::Conflict => f.write_str("conflicting conditional write"),
            Self::RangeNotSatisfiable => f.write_str("range not satisfiable"),
            Self::SlowDown => f.write_str("slow down"),
            Self::Server(code) => write!(f, "server error {code}"),
            Self::Timeout => f.write_str("attempt timed out"),
            Self::Network(why) => write!(f, "network: {why}"),
            Self::Exhausted(last) => write!(f, "retries exhausted, last: {last}"),
            Self::Ambiguous => f.write_str("conditional write outcome unknown"),
            Self::BudgetExhausted => f.write_str("request budget exhausted"),
            Self::Integrity(why) => write!(f, "integrity: {why}"),
            Self::InvalidKey(key) => write!(f, "invalid key {key:?}"),
            Self::InvalidRange => f.write_str("invalid range"),
            Self::Refused(why) => write!(f, "refused: {why}"),
            Self::Revoked => write!(f, "the database's keys were revoked"),
            Self::PagesExhausted => write!(f, "managed pages exhausted"),
        }
    }
}

impl std::error::Error for BlobError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transient_and_ambiguous_are_distinct() {
        let all = [
            BlobError::NotFound,
            BlobError::PreconditionFailed,
            BlobError::Conflict,
            BlobError::RangeNotSatisfiable,
            BlobError::SlowDown,
            BlobError::Server(500),
            BlobError::Timeout,
            BlobError::Network("reset".into()),
            BlobError::Exhausted(Box::new(BlobError::Timeout)),
            BlobError::Ambiguous,
            BlobError::BudgetExhausted,
            BlobError::Integrity("crc".into()),
            BlobError::InvalidKey("/".into()),
            BlobError::InvalidRange,
            BlobError::Revoked,
            BlobError::PagesExhausted,
            BlobError::Refused("403".into()),
        ];
        let transient: Vec<_> = all.iter().filter(|e| e.is_transient()).collect();
        assert_eq!(transient.len(), 4);
        // SlowDown is refused before the request runs, so it never leaves a write ambiguous.
        assert!(!BlobError::SlowDown.is_ambiguous());
        assert!(BlobError::Timeout.is_ambiguous());
        assert!(
            !BlobError::Conflict.is_transient(),
            "409 is a lost race, not success to retry blindly"
        );
        for e in &all {
            assert!(!e.to_string().is_empty());
        }
    }
}
