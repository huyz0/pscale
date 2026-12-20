//! When to send a duplicate GET: after the recent p95 latency, and for at most a fixed share of
//! GETs, so the tail is cut without the request count growing past that share (NFR-L3).

use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

/// Hedging policy, a cluster setting.
#[derive(Clone, Debug, PartialEq)]
pub struct HedgeSettings {
    /// The latency quantile after which a duplicate is sent.
    pub quantile: f64,
    /// Never hedge sooner than this.
    pub min_delay: Duration,
    /// Never wait longer than this before hedging.
    pub max_delay: Duration,
    /// The delay used until `warmup` samples have been seen.
    pub initial_delay: Duration,
    /// Samples needed before the quantile is trusted.
    pub warmup: usize,
    /// Hedges as a share of GETs, at most.
    pub max_share: f64,
}

impl Default for HedgeSettings {
    fn default() -> Self {
        Self {
            quantile: 0.95,
            min_delay: Duration::from_millis(5),
            max_delay: Duration::from_millis(500),
            initial_delay: Duration::from_millis(100),
            warmup: 32,
            max_share: 0.05,
        }
    }
}

/// Samples kept for the quantile.
const WINDOW: usize = 256;
/// Hedge credit never accrues past this, so a quiet hour cannot fund a hedging storm.
const MAX_CREDIT: f64 = 8.0;

struct State {
    samples: [u64; WINDOW],
    next: usize,
    seen: usize,
    delay: Duration,
    credit: f64,
}

/// Recent GET latencies and the hedge allowance.
pub(crate) struct Hedger {
    settings: HedgeSettings,
    state: Mutex<State>,
}

impl Hedger {
    pub(crate) fn new(settings: HedgeSettings) -> Self {
        let state = State {
            samples: [0; WINDOW],
            next: 0,
            seen: 0,
            delay: settings.initial_delay,
            credit: 1.0,
        };
        Self {
            settings,
            state: Mutex::new(state),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The delay before a GET is hedged now.
    pub(crate) fn delay(&self) -> Duration {
        self.state().delay
    }

    /// A GET started: it earns `max_share` of a hedge.
    pub(crate) fn started(&self) {
        let mut state = self.state();
        state.credit = (state.credit + self.settings.max_share).min(MAX_CREDIT);
    }

    /// Spend one hedge if the allowance has it.
    pub(crate) fn take(&self) -> bool {
        let mut state = self.state();
        if state.credit >= 1.0 {
            state.credit -= 1.0;
            true
        } else {
            false
        }
    }

    /// Record a successful attempt's latency; every 16 samples the delay is recomputed.
    pub(crate) fn record(&self, latency: Duration) {
        let mut state = self.state();
        let slot = state.next;
        state.samples[slot] = u64::try_from(latency.as_nanos()).unwrap_or(u64::MAX);
        state.next = (slot + 1) % WINDOW;
        state.seen += 1;
        if state.seen >= self.settings.warmup && state.seen.is_multiple_of(16) {
            let n = state.seen.min(WINDOW);
            let mut sorted = state.samples;
            let window = &mut sorted[..n];
            let rank = ((n as f64 * self.settings.quantile).ceil() as usize).clamp(1, n) - 1;
            let (_, q, _) = window.select_nth_unstable(rank);
            state.delay =
                Duration::from_nanos(*q).clamp(self.settings.min_delay, self.settings.max_delay);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delay_follows_the_quantile_within_its_clamp() {
        let h = Hedger::new(HedgeSettings::default());
        assert_eq!(h.delay(), Duration::from_millis(100));
        for i in 0..256u64 {
            // 96% at 20 ms, 4% at 400 ms: the p95 is 20 ms.
            h.record(Duration::from_millis(if i % 25 == 0 { 400 } else { 20 }));
        }
        assert_eq!(h.delay(), Duration::from_millis(20));
        for _ in 0..256 {
            h.record(Duration::from_secs(3));
        }
        assert_eq!(h.delay(), Duration::from_millis(500));
        for _ in 0..256 {
            h.record(Duration::from_micros(10));
        }
        assert_eq!(h.delay(), Duration::from_millis(5));
    }

    #[test]
    fn hedges_are_capped_at_their_share() {
        let h = Hedger::new(HedgeSettings::default());
        let mut hedges = 0;
        for _ in 0..10_000 {
            h.started();
            if h.take() {
                hedges += 1;
            }
        }
        // One initial credit plus 5% of 10,000, give or take float rounding.
        assert!((500..=501).contains(&hedges), "{hedges}");
        for _ in 0..1_000_000 {
            h.started();
        }
        let burst = (0..100).filter(|_| h.take()).count();
        assert_eq!(burst, 8, "a quiet spell funds at most MAX_CREDIT hedges");
    }
}
