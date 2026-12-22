//! The machine's clock.

use std::time::{SystemTime, UNIX_EPOCH};

use pscale_sim::{Clock, SimTime};

/// The time since 1970-01-01. One that stands before it reads as it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> SimTime {
        let since = SystemTime::now().duration_since(UNIX_EPOCH);
        SimTime::ZERO + since.unwrap_or_default()
    }
}
