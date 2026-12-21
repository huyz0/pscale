//! A group table that outgrows its budget fails with `53200` before it
//! takes the memory (AC-69, "reserve before allocating"): the heap the
//! query holds never passes the budget by more than its input batch.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use pscale_exec::error::SqlState;
use pscale_exec::expr::{AggExpr, AggFunc, Expr};
use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::{Context, build, collect};
use pscale_exec::plan::PhysicalPlan;
use pscale_exec::scalar::eval::Env;
use pscale_exec::testgen::suite;

/// Counts live heap bytes and their peak.
struct Peak;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

fn add(n: usize) {
    let now = LIVE.fetch_add(n, Ordering::Relaxed) + n;
    PEAK.fetch_max(now, Ordering::Relaxed);
}

// SAFETY: every call forwards to `System` with the caller's layout; the
// counters only observe.
#[allow(unsafe_code)]
unsafe impl GlobalAlloc for Peak {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        add(l.size());
        // SAFETY: the caller's contract, passed on.
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        LIVE.fetch_sub(l.size(), Ordering::Relaxed);
        // SAFETY: the caller's contract, passed on.
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        // Both blocks may be live while the bytes move.
        add(new);
        // SAFETY: the caller's contract, passed on.
        let q = unsafe { System.realloc(p, l, new) };
        LIVE.fetch_sub(l.size(), Ordering::Relaxed);
        q
    }
}

#[global_allocator]
static GLOBAL: Peak = Peak;

/// Room for the scan's batch and the operators' small scratch.
const SLACK: usize = 512 * 1024;

#[test]
fn a_group_table_never_takes_memory_past_its_budget() {
    let t = suite::table();
    let src = suite::source(&t, 300_000);
    // SELECT id, count(*), max(s) FROM t GROUP BY id: every row a group.
    let plan = PhysicalPlan::HashAggregate {
        input: Box::new(PhysicalPlan::SeqScan {
            table: t.clone(),
            projection: vec![0, 4],
            filter: None,
        }),
        group_by: vec![(Expr::Column(0), "id".into())],
        aggs: vec![
            (AggExpr::new(AggFunc::CountStar, None), "count".into()),
            (
                AggExpr::new(AggFunc::Max, Some(Expr::Column(1))),
                "max".into(),
            ),
        ],
    };
    for limit in [1 << 20, 3 << 20, 7 << 20] {
        let budget = MemoryBudget::new(limit);
        let cx = Context {
            env: Env::default(),
            source: &src,
        };
        let base = LIVE.load(Ordering::Relaxed);
        PEAK.store(base, Ordering::Relaxed);
        let r = build(&plan, &budget).and_then(|mut op| collect(op.as_mut(), &cx));
        let peak = PEAK.load(Ordering::Relaxed) - base;
        assert_eq!(r.unwrap_err().state, SqlState::OutOfMemory);
        assert!(
            peak <= limit + SLACK,
            "budget {limit}: the query held {peak} bytes"
        );
    }
}
