//! The production [`Timer`]: Tokio's monotonic clock and sleep. The only file in this crate
//! that names a real clock; the simulator uses [`crate::VirtualTime`] instead.

use std::time::Duration;

use futures_util::future::BoxFuture;
use pscale_sim::SimTime;
use tokio::time::Instant;

use crate::Timer;

/// Tokio's clock, measured from when the timer was made. Must be used inside a Tokio runtime
/// with the time driver enabled.
#[derive(Clone, Copy, Debug)]
pub struct TokioTimer {
    start: Instant,
}

impl TokioTimer {
    /// A timer whose zero is now.
    pub fn new() -> Self {
        Self {
            start: Instant::now(),
        }
    }
}

impl Default for TokioTimer {
    fn default() -> Self {
        Self::new()
    }
}

impl Timer for TokioTimer {
    fn now(&self) -> SimTime {
        let nanos = Instant::now().duration_since(self.start).as_nanos();
        SimTime::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
    }

    fn sleep(&self, d: Duration) -> BoxFuture<'static, ()> {
        Box::pin(tokio::time::sleep(d))
    }
}
