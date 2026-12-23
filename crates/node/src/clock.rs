//! The machine's clocks.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use pscale_sim::{Clock, SimTime};
use rustix::time::{ClockId, clock_gettime};

/// The time since 1970-01-01. One that stands before it reads as it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> SimTime {
        let since = SystemTime::now().duration_since(UNIX_EPOCH);
        SimTime::ZERO + since.unwrap_or_default()
    }
}

/// The time since the machine started, asleep or not. Nobody sets it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Uptime;

impl Clock for Uptime {
    fn now(&self) -> SimTime {
        let t = clock_gettime(ClockId::Boottime);
        let (secs, nanos) = (t.tv_sec.unsigned_abs(), t.tv_nsec.unsigned_abs());
        SimTime::ZERO + Duration::from_secs(secs) + Duration::from_nanos(nanos)
    }
}
