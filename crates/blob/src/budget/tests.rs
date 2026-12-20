use std::time::Duration;

use super::*;
use crate::{VirtualTime, block_on};

/// Small figures so a test runs the whole burst: ceiling 100/s, mean 1/s, 10 s window, so the
/// sustained bucket holds (100 − 1) × 10 = 990.
fn small() -> BudgetSettings {
    BudgetSettings {
        get: ClassLimits {
            peak_per_s: 100.0,
            sustained_per_s: 1.0,
        },
        put: ClassLimits {
            peak_per_s: 10.0,
            sustained_per_s: 0.5,
        },
        burst_window: Duration::from_secs(10),
        background_reserve: 0.25,
        background_trickle: 0.5,
        foreground_max_wait: Duration::from_secs(3600),
    }
}

/// Acquire `n` tokens back to back and return the second each was granted in.
fn grant_seconds(
    budget: &Budget,
    time: &VirtualTime,
    op: Op,
    prio: Priority,
    n: usize,
) -> Vec<u64> {
    let meter = Meter::default();
    block_on(time, async {
        let mut at = Vec::with_capacity(n);
        for _ in 0..n {
            budget.acquire(op, prio, time, &meter).await.unwrap();
            at.push(time.now().as_nanos() / 1_000_000_000);
        }
        at
    })
}

fn per_second(at: &[u64]) -> Vec<usize> {
    let last = at.last().copied().unwrap_or(0) as usize;
    let mut counts = vec![0; last + 1];
    for s in at {
        counts[*s as usize] += 1;
    }
    counts
}

#[test]
fn the_ceiling_holds_every_second_and_the_burst_ends_at_the_mean() {
    let time = VirtualTime::new();
    let budget = Budget::new(small(), time.now());
    let at = grant_seconds(&budget, &time, Op::Get, Priority::Foreground, 1100);
    let counts = per_second(&at);
    // Never above the ceiling plus the peak depth (100 + 10) in any second.
    assert!(counts.iter().all(|c| *c <= 110), "{counts:?}");
    // The sustained bucket (990) plus its refill runs out a little after the 10 s window...
    let burst_end = counts.iter().position(|c| *c <= 2).unwrap();
    assert!(
        (9..=11).contains(&burst_end),
        "burst ended at {burst_end}s: {counts:?}"
    );
    // ...and from then on the node runs at the mean.
    assert!(
        counts[burst_end + 1..counts.len() - 1]
            .iter()
            .all(|c| *c == 1),
        "{counts:?}"
    );
}

#[test]
fn puts_and_lists_share_a_class_and_deletes_are_free() {
    let time = VirtualTime::new();
    let budget = Budget::new(small(), time.now());
    let meter = Meter::default();
    block_on(&time, async {
        // The PUT peak bucket holds a tenth of a second of 10/s: one token.
        for _ in 0..1 {
            budget
                .acquire(Op::Put, Priority::Foreground, &time, &meter)
                .await
                .unwrap();
        }
        for _ in 0..1000 {
            budget
                .acquire(Op::Delete, Priority::Foreground, &time, &meter)
                .await
                .unwrap();
        }
    });
    assert_eq!(
        time.now(),
        SimTime::ZERO,
        "one PUT fits the peak bucket; deletes cost nothing"
    );
    assert!(
        !budget.try_acquire(Op::List, Priority::Foreground, &time),
        "LIST spends the PUT class"
    );
    assert!(
        budget.try_acquire(Op::Head, Priority::Foreground, &time),
        "GET class untouched"
    );
}

#[test]
fn background_keeps_off_the_reserve_and_still_trickles() {
    let time = VirtualTime::new();
    let budget = Budget::new(small(), time.now());
    // Background alone may take the sustained bucket down to its reserve: 990 × 0.75.
    let at = grant_seconds(&budget, &time, Op::Get, Priority::Background, 800);
    let first_slow = per_second(&at).iter().position(|c| *c <= 1).unwrap();
    assert!(
        (7..=9).contains(&first_slow),
        "background burst lasted {first_slow}s"
    );
    // Background sits at the reserve and takes the refill (the mean) while nobody else needs it.
    // Foreground then spends below the reserve...
    grant_seconds(&budget, &time, Op::Get, Priority::Foreground, 100);
    // ...and background trickles at half the mean: one every two seconds.
    let start = time.now();
    grant_seconds(&budget, &time, Op::Get, Priority::Background, 10);
    let secs = time.now().since(start).as_secs();
    assert!((18..=21).contains(&secs), "10 trickled grants took {secs}s");
    // Foreground still finds the reserve there.
    assert!(budget.try_acquire(Op::Get, Priority::Foreground, &time));
}

#[test]
fn foreground_is_refused_after_its_wait_bound() {
    let time = VirtualTime::new();
    let mut settings = small();
    settings.foreground_max_wait = Duration::from_millis(500);
    settings.put = ClassLimits {
        peak_per_s: 1.0,
        sustained_per_s: 0.1,
    };
    let budget = Budget::new(settings, time.now());
    let meter = Meter::default();
    let out = block_on(&time, async {
        let mut out = Vec::new();
        for _ in 0..3 {
            out.push(
                budget
                    .acquire(Op::Put, Priority::Foreground, &time, &meter)
                    .await,
            );
        }
        out
    });
    assert_eq!(
        out,
        [
            Ok(()),
            Err(BlobError::BudgetExhausted),
            Err(BlobError::BudgetExhausted)
        ]
    );
    let snap = meter.snapshot();
    assert_eq!((snap.budget_refusals, snap.budget_waits), (2, 0));
    assert!(
        time.now().as_nanos() < 500_000_000,
        "refused without sleeping past the bound"
    );
}

#[test]
fn defaults_are_oq34s_figures() {
    let d = BudgetSettings::default();
    assert_eq!((d.get.peak_per_s, d.get.sustained_per_s), (2000.0, 10.0));
    assert_eq!((d.put.peak_per_s, d.put.sustained_per_s), (100.0, 0.5));
    assert_eq!(d.burst_window, Duration::from_secs(600));
}

#[test]
fn a_bucket_that_can_never_fill_says_so() {
    let b = Bucket::full(2.0, 1.0);
    assert_eq!(b.wait_for(3.0), f64::INFINITY);
    let b = Bucket {
        tokens: 0.0,
        depth: 2.0,
        rate: 0.0,
    };
    assert_eq!(b.wait_for(1.0), f64::INFINITY);
}

/// The most grants any window of `width` holds, wherever it starts.
fn busiest_window(at_ns: &[u64], width: Duration) -> usize {
    let w = width.as_nanos() as u64;
    let mut best = 0;
    let mut lo = 0;
    for hi in 0..at_ns.len() {
        while at_ns[hi] - at_ns[lo] >= w {
            lo += 1;
        }
        best = best.max(hi - lo + 1);
    }
    best
}

#[test]
fn no_sliding_second_takes_more_than_the_ceiling_plus_the_peak_depth_even_after_idling() {
    let time = VirtualTime::new();
    let budget = Budget::new(small(), time.now());
    let meter = Meter::default();
    let at = block_on(&time, async {
        let mut at = Vec::new();
        for round in 0..3 {
            for _ in 0..250 {
                budget
                    .acquire(Op::Get, Priority::Foreground, &time, &meter)
                    .await
                    .unwrap();
                at.push(time.now().as_nanos());
            }
            // Idle long enough for the peak bucket to fill again.
            if round < 2 {
                time.sleep(Duration::from_secs(3)).await;
            }
        }
        at
    });
    let most = busiest_window(&at, Duration::from_secs(1));
    // Ceiling 100/s, depth 10: a window may hold the full bucket and a second of refill.
    assert!((100..=111).contains(&most), "{most}");
}
