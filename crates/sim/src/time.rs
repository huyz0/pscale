//! Virtual time. A simulation never reads the real clock.

use std::fmt;
use std::ops::Add;
use std::time::Duration;

/// A point in simulated time, in nanoseconds since the simulation began.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SimTime(u64);

impl SimTime {
    /// The start of every simulation.
    pub const ZERO: SimTime = SimTime(0);

    /// The instant `nanos` nanoseconds after the start.
    pub const fn from_nanos(nanos: u64) -> Self {
        SimTime(nanos)
    }

    /// Nanoseconds since the start.
    pub const fn as_nanos(self) -> u64 {
        self.0
    }

    /// The time elapsed since `earlier`, or zero if `earlier` is later.
    pub fn since(self, earlier: SimTime) -> Duration {
        Duration::from_nanos(self.0.saturating_sub(earlier.0))
    }
}

impl Add<Duration> for SimTime {
    type Output = SimTime;

    /// Saturates at the end of time (about 584 years) rather than wrapping.
    fn add(self, d: Duration) -> SimTime {
        let nanos = u64::try_from(d.as_nanos()).unwrap_or(u64::MAX);
        SimTime(self.0.saturating_add(nanos))
    }
}

impl fmt::Display for SimTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{:06}ms", self.0 / 1_000_000, self.0 % 1_000_000)
    }
}

/// The source of the current time. Production code takes a `Clock`; the
/// simulator hands it virtual time.
pub trait Clock {
    /// The current time.
    fn now(&self) -> SimTime;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_and_since() {
        let t = SimTime::ZERO + Duration::from_micros(1500);
        assert_eq!(t.as_nanos(), 1_500_000);
        assert_eq!(t.since(SimTime::ZERO), Duration::from_micros(1500));
        assert_eq!(SimTime::ZERO.since(t), Duration::ZERO);
    }

    #[test]
    fn add_saturates() {
        let t = SimTime::from_nanos(u64::MAX - 1) + Duration::from_secs(1);
        assert_eq!(t.as_nanos(), u64::MAX);
        assert_eq!((SimTime::ZERO + Duration::MAX).as_nanos(), u64::MAX);
    }

    #[test]
    fn displays_milliseconds() {
        assert_eq!(SimTime::from_nanos(2_000_123).to_string(), "2.000123ms");
    }
}
