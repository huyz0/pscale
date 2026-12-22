//! The hybrid logical clock and its `u64` timestamp.
//!
//! A [`Timestamp`] is microseconds since 2025-01-01T00:00Z in the high 54
//! bits and a logical counter in the low 10, so integer order is HLC order
//! and `next()` is the next logical tick. [`Hlc`] reads physical time
//! through [`pscale_sim::Clock`], which must count from the same epoch:
//! a requirement on the real clock that will implement it. See docs/design/acid.md §4.1 and decisions OQ-7, OQ-44.

use std::fmt;
use std::time::Duration;

use pscale_sim::{Clock, SimTime};

/// Bits of the logical counter.
pub const LOGICAL_BITS: u32 = 10;
const LOGICAL_MASK: u64 = (1 << LOGICAL_BITS) - 1;
/// The largest microsecond count a timestamp can hold.
const MAX_MICROS: u64 = u64::MAX >> LOGICAL_BITS;

/// A hybrid logical clock timestamp; integer order is HLC order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp(u64);

impl Timestamp {
    /// Before every commit: the snapshot that sees nothing.
    pub const ZERO: Timestamp = Timestamp(0);
    /// After every commit: the snapshot that sees everything. Never a commit timestamp.
    pub const MAX: Timestamp = Timestamp(u64::MAX);

    /// From its persisted form.
    pub const fn from_u64(v: u64) -> Self {
        Timestamp(v)
    }

    /// Its persisted form, order-preserving.
    pub const fn as_u64(self) -> u64 {
        self.0
    }

    /// From microseconds since the epoch and a logical count; the count is
    /// truncated to its bits and the microseconds to theirs.
    pub const fn from_parts(micros: u64, logical: u64) -> Self {
        Timestamp((micros << LOGICAL_BITS) | (logical & LOGICAL_MASK))
    }

    /// Microseconds since 2025-01-01T00:00Z.
    pub const fn micros(self) -> u64 {
        self.0 >> LOGICAL_BITS
    }

    /// The logical counter.
    pub const fn logical(self) -> u64 {
        self.0 & LOGICAL_MASK
    }

    /// The next timestamp; saturates at [`Timestamp::MAX`].
    pub const fn next(self) -> Self {
        Timestamp(self.0.saturating_add(1))
    }

    /// The timestamp before; [`Timestamp::ZERO`] has none and stays.
    pub const fn prev(self) -> Self {
        Timestamp(self.0.saturating_sub(1))
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.micros(), self.logical())
    }
}

/// What a clock whose error is known says: true time is in between (decision OQ-7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bounds {
    /// Every clock with a true bound is past this.
    pub earliest: SimTime,
    /// None is.
    pub latest: SimTime,
}

impl Bounds {
    /// Of a clock that reads `now` and is wrong by at most `error`.
    pub fn around(now: SimTime, error: Duration) -> Self {
        let nanos = u64::try_from(error.as_nanos()).unwrap_or(u64::MAX);
        Bounds {
            earliest: SimTime::from_nanos(now.as_nanos().saturating_sub(nanos)),
            latest: now + error,
        }
    }

    /// The snapshot of a transaction over several groups that begins now: at or above every
    /// commit anyone was shown.
    pub fn snapshot(&self) -> Timestamp {
        Timestamp::from_parts(self.latest.as_nanos() / 1_000, 0)
    }
}

/// A remote timestamp the clock will not take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClockError {
    /// The remote timestamp is further ahead of local physical time than
    /// `max_offset` allows: a clock is broken, or a message is forged.
    AheadOfMaxOffset {
        /// The timestamp refused.
        remote: Timestamp,
        /// Local physical time when it was refused, in microseconds.
        local_micros: u64,
    },
}

impl fmt::Display for ClockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ClockError::AheadOfMaxOffset {
                remote,
                local_micros,
            } => write!(
                f,
                "remote timestamp {remote} is beyond max_offset of local time {local_micros}us"
            ),
        }
    }
}

impl std::error::Error for ClockError {}

/// A hybrid logical clock. Not shared: a group leader owns one.
#[derive(Debug)]
pub struct Hlc {
    last: Timestamp,
    max_offset: Duration,
}

impl Hlc {
    /// A clock that refuses remote timestamps more than `max_offset` ahead.
    pub fn new(max_offset: Duration) -> Self {
        Hlc {
            last: Timestamp::ZERO,
            max_offset,
        }
    }

    /// The configured bound on clock offset between nodes.
    pub fn max_offset(&self) -> Duration {
        self.max_offset
    }

    /// The last timestamp issued or observed.
    pub fn last(&self) -> Timestamp {
        self.last
    }

    /// A timestamp strictly above every one this clock issued, observed or
    /// was floored at, and at least physical time.
    pub fn now(&mut self, clock: &impl Clock) -> Timestamp {
        let physical = Timestamp::from_parts(physical_micros(clock), 0);
        self.last = physical.max(self.last.next());
        self.last
    }

    /// Never issue a timestamp at or below `floor` (a new leader's lease
    /// expiry, a moved bucket's `ts_floor`).
    pub fn raise_floor(&mut self, floor: Timestamp) {
        self.last = self.last.max(floor);
    }

    /// Takes a timestamp from another node, so later ones order after it;
    /// refuses one more than `max_offset` ahead of local physical time.
    pub fn observe(&mut self, clock: &impl Clock, remote: Timestamp) -> Result<(), ClockError> {
        let local_micros = physical_micros(clock);
        let bound = u64::try_from(self.max_offset.as_micros()).unwrap_or(u64::MAX);
        if remote.micros() > local_micros.saturating_add(bound) {
            return Err(ClockError::AheadOfMaxOffset {
                remote,
                local_micros,
            });
        }
        self.raise_floor(remote);
        Ok(())
    }
}

fn physical_micros(clock: &impl Clock) -> u64 {
    (clock.now().as_nanos() / 1_000).min(MAX_MICROS - 1)
}

#[cfg(test)]
mod tests;
