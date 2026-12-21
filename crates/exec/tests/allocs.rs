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

#[test]
fn scan_filter_project_allocates_at_most_two_times_a_batch() {
    const WARM: usize = 8;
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
