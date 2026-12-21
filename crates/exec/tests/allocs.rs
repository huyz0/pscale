//! No per-row heap allocation (AC-70): a scan, filter and project pipeline
//! over the suite's table makes at most 2 allocations per batch once warm,
//! counted by an instrumented global allocator.

use std::alloc::System;

use pscale_exec::batch::Batch;
use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::{Context, build};
use pscale_exec::scalar::eval::Env;
use pscale_exec::testgen::suite;
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

/// Allocations per batch once warm: the computed column's values and its
/// validity.
const ALLOCS_PER_BATCH: f64 = 2.0;

/// The counter is process-wide: one counted run at a time.
static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn scan_filter_project_allocates_at_most_two_times_a_batch() {
    const WARM: usize = 8;
    let _one = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let t = suite::table();
    let src = suite::source(&t, 100_000);
    let (name, plan) = suite::queries(&t)
        .into_iter()
        .next()
        .expect("the suite has queries");
    assert_eq!(name, "scan_filter_project");
    let budget = MemoryBudget::new(1 << 30);
    let cx = Context {
        env: Env::default(),
        source: &src,
        interrupt: None,
    };
    let mut op = build(&plan, &budget).unwrap();
    let mut out = Batch::empty();
    for _ in 0..WARM {
        assert!(op.next(&cx, &mut out).unwrap());
    }
    let region = Region::new(GLOBAL);
    let mut batches = 0usize;
    while op.next(&cx, &mut out).unwrap() {
        batches += 1;
    }
    let per = region.change().allocations as f64 / batches as f64;
    assert!(batches > 30, "only {batches} batches counted");
    assert!(
        per <= ALLOCS_PER_BATCH,
        "allocated {per} times per batch, budget {ALLOCS_PER_BATCH}"
    );
}

/// A grouped aggregate over 200,000 rows (98 input batches, 1,000
/// groups): every allocation of the whole run, table growth and output
/// included, at most 2 per input batch.
#[test]
fn grouped_aggregate_allocates_at_most_two_times_an_input_batch() {
    const ROWS: usize = 200_000;
    let _one = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let t = suite::table();
    let src = suite::source(&t, ROWS);
    let (_, plan) = suite::queries(&t)
        .into_iter()
        .find(|(n, _)| *n == "group_by_1k")
        .expect("the suite groups");
    let budget = MemoryBudget::new(1 << 30);
    let cx = Context {
        env: Env::default(),
        source: &src,
        interrupt: None,
    };
    let mut op = build(&plan, &budget).unwrap();
    let mut out = Batch::empty();
    let region = Region::new(GLOBAL);
    let mut groups = 0;
    while op.next(&cx, &mut out).unwrap() {
        groups += out.rows();
    }
    let allocs = region.change().allocations;
    assert_eq!(groups, 1_000);
    let per = allocs as f64 / ROWS.div_ceil(pscale_exec::batch::BATCH_ROWS) as f64;
    assert!(
        per <= ALLOCS_PER_BATCH,
        "allocated {allocs} times, {per} per input batch, budget {ALLOCS_PER_BATCH}"
    );
}

/// A hash join probed by 200,000 rows (98 batches) against a 1,000-row
/// build, counted with the aggregate above it: every allocation of the
/// whole run, build included, per probe batch.
#[test]
fn hash_join_allocates_at_most_two_times_a_probe_batch() {
    const ROWS: usize = 200_000;
    let _one = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let t = suite::table();
    let src = suite::source(&t, ROWS);
    let (_, plan) = suite::queries(&t)
        .into_iter()
        .find(|(n, _)| *n == "join_fanout")
        .expect("the suite joins");
    let budget = MemoryBudget::new(1 << 30);
    let cx = Context {
        env: Env::default(),
        source: &src,
        interrupt: None,
    };
    let mut op = build(&plan, &budget).unwrap();
    let mut out = Batch::empty();
    let region = Region::new(GLOBAL);
    while op.next(&cx, &mut out).unwrap() {}
    let allocs = region.change().allocations;
    let per = allocs as f64 / ROWS.div_ceil(pscale_exec::batch::BATCH_ROWS) as f64;
    assert!(
        per <= ALLOCS_PER_BATCH,
        "allocated {allocs} times, {per} per probe batch, budget {ALLOCS_PER_BATCH}"
    );
}
