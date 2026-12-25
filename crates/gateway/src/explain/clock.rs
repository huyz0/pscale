//! The time that `EXPLAIN` tells: of this machine, as no answer but its own depends on it.

use std::sync::OnceLock;
use std::time::Instant;

/// Nanoseconds since the first call.
pub(super) fn nanoseconds() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    let took = START.get_or_init(Instant::now).elapsed();
    u64::try_from(took.as_nanos()).unwrap_or(u64::MAX)
}
