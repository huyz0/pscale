//! Per-node request budgets (OQ-34, NFR-E5): a steady mean and a time-boxed burst ceiling for
//! each price class, as two token buckets a request must both pass.
//!
//! - The **peak** bucket refills at the burst ceiling (2,000 GET/s, 100 PUT/s) and holds a
//!   tenth of a second of it ([`PEAK_DEPTH_S`]): no one-second window, wherever it starts, takes
//!   more than the ceiling plus that depth (1.1×). A full second deep would let an idle node
//!   spend a full bucket and a second of refill in one window: twice the ceiling.
//! - The **sustained** bucket refills at the steady mean (10 GET/s, 0.5 PUT/s) and holds
//!   `(peak − mean) × window`: a full node may run at the ceiling for the window (10 min), then
//!   falls back to the mean. It starts full, so a restarted node can warm at once.
//! - **Background** work (warming, prefetch, compaction, GC) may not take the last
//!   `background_reserve` of the sustained bucket, so it never starves a query. Below the
//!   reserve it still gets `background_trickle` of the steady mean, so warming after a long
//!   burst slows rather than stops. It waits as long as it must. **Foreground** work waits at
//!   most `foreground_max_wait`, then is refused.

use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use pscale_sim::SimTime;

use crate::{BlobError, Meter, Op, Priority, Timer};

/// The limits of one price class.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClassLimits {
    /// The ceiling: requests per second, never exceeded.
    pub peak_per_s: f64,
    /// The steady mean, requests per second.
    pub sustained_per_s: f64,
}

/// The node's request budget, a cluster setting.
#[derive(Clone, Debug, PartialEq)]
pub struct BudgetSettings {
    /// GET and HEAD, priced as GETs.
    pub get: ClassLimits,
    /// PUT and LIST, priced as PUTs.
    pub put: ClassLimits,
    /// How long a node may run at the ceiling before it falls back to the mean.
    pub burst_window: Duration,
    /// The share of the sustained bucket only foreground work may take.
    pub background_reserve: f64,
    /// The share of the steady mean background work still gets once the sustained bucket is
    /// below the reserve.
    pub background_trickle: f64,
    /// The longest a foreground request waits for the budget before it is refused.
    pub foreground_max_wait: Duration,
}

impl Default for BudgetSettings {
    /// OQ-34's figures: steady ≤ 10 GET/s and ≤ 0.5 PUT/s, bursts ≤ 2,000 and ≤ 100 for ≤ 10
    /// min.
    fn default() -> Self {
        Self {
            get: ClassLimits {
                peak_per_s: 2000.0,
                sustained_per_s: 10.0,
            },
            put: ClassLimits {
                peak_per_s: 100.0,
                sustained_per_s: 0.5,
            },
            burst_window: Duration::from_secs(600),
            background_reserve: 0.25,
            background_trickle: 0.5,
            foreground_max_wait: Duration::from_secs(1),
        }
    }
}

#[derive(Debug)]
struct Bucket {
    tokens: f64,
    depth: f64,
    rate: f64,
}

impl Bucket {
    fn full(depth: f64, rate: f64) -> Self {
        Self {
            tokens: depth,
            depth,
            rate,
        }
    }

    fn refill(&mut self, secs: f64) {
        self.tokens = (self.tokens + secs * self.rate).min(self.depth);
    }

    /// Seconds until the bucket holds `need` tokens; infinite when it never will.
    fn wait_for(&self, need: f64) -> f64 {
        if self.tokens >= need {
            0.0
        } else if need > self.depth || self.rate <= 0.0 {
            f64::INFINITY
        } else {
            (need - self.tokens) / self.rate
        }
    }
}

#[derive(Debug)]
struct Class {
    peak: Bucket,
    sustained: Bucket,
    trickle: Bucket,
}

#[derive(Debug)]
struct State {
    last: SimTime,
    classes: [Class; 2],
}

/// The token buckets of one node.
#[derive(Debug)]
pub struct Budget {
    settings: BudgetSettings,
    state: Mutex<State>,
}

/// The shortest sleep while waiting for tokens, so a waiter does not spin.
const MIN_WAIT: Duration = Duration::from_millis(1);

fn class_of(op: Op) -> Option<usize> {
    match op {
        Op::Get | Op::Head => Some(0),
        Op::Put | Op::List => Some(1),
        Op::Delete => None,
    }
}

/// How many seconds of the ceiling the peak bucket holds: the most a one-second window can
/// take above the ceiling, as a fraction of it.
pub const PEAK_DEPTH_S: f64 = 0.1;

impl Budget {
    /// Full buckets at time `now`.
    pub fn new(settings: BudgetSettings, now: SimTime) -> Self {
        let window = settings.burst_window.as_secs_f64();
        let trickle = settings.background_trickle;
        let class = |l: ClassLimits| Class {
            peak: Bucket::full((l.peak_per_s * PEAK_DEPTH_S).max(1.0), l.peak_per_s),
            sustained: Bucket::full(
                ((l.peak_per_s - l.sustained_per_s) * window).max(1.0),
                l.sustained_per_s,
            ),
            trickle: Bucket::full(1.0, trickle * l.sustained_per_s),
        };
        let state = State {
            last: now,
            classes: [class(settings.get), class(settings.put)],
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

    /// Take one token for `op` now, or say how long until one is available to `priority`.
    fn try_take(&self, op: Op, priority: Priority, now: SimTime) -> Result<(), Duration> {
        let Some(i) = class_of(op) else { return Ok(()) };
        let mut state = self.state();
        let secs = now.since(state.last).as_secs_f64();
        state.last = state.last.max(now);
        let class = &mut state.classes[i];
        class.peak.refill(secs);
        class.sustained.refill(secs);
        class.trickle.refill(secs);
        let peak = class.peak.wait_for(1.0);
        let (wait, trickle) = match priority {
            Priority::Foreground => (peak.max(class.sustained.wait_for(1.0)), false),
            Priority::Background => {
                let floor = self.settings.background_reserve * class.sustained.depth;
                let above = class.sustained.wait_for(1.0 + floor);
                let below = class
                    .trickle
                    .wait_for(1.0)
                    .max(class.sustained.wait_for(1.0));
                if above <= below {
                    (peak.max(above), false)
                } else {
                    (peak.max(below), true)
                }
            }
        };
        if wait == 0.0 {
            class.peak.tokens -= 1.0;
            class.sustained.tokens -= 1.0;
            if trickle {
                class.trickle.tokens -= 1.0;
            }
            return Ok(());
        }
        Err(Duration::try_from_secs_f64(wait)
            .unwrap_or(Duration::MAX)
            .max(MIN_WAIT))
    }

    /// Take a token without waiting: for a hedge, which is skipped rather than delayed.
    pub fn try_acquire(&self, op: Op, priority: Priority, timer: &dyn Timer) -> bool {
        self.try_take(op, priority, timer.now()).is_ok()
    }

    /// Wait for a token for `op`. Background work waits as long as it must; foreground work
    /// is refused with `BudgetExhausted` once it would wait past `foreground_max_wait`.
    pub async fn acquire(
        &self,
        op: Op,
        priority: Priority,
        timer: &dyn Timer,
        meter: &Meter,
    ) -> Result<(), BlobError> {
        let mut waited = Duration::ZERO;
        loop {
            match self.try_take(op, priority, timer.now()) {
                Ok(()) => return Ok(()),
                Err(wait) => {
                    if priority == Priority::Foreground
                        && waited + wait > self.settings.foreground_max_wait
                    {
                        meter.budget_refusal();
                        return Err(BlobError::BudgetExhausted);
                    }
                    meter.budget_wait();
                    timer.sleep(wait).await;
                    waited += wait;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
