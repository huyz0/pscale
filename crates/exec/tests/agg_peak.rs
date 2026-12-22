//! A group table, a `DISTINCT` set or a hash join's table that outgrows
//! its budget fails with `53200` before it takes the memory (AC-69,
//! "reserve before allocating"): the heap the query holds never passes the
//! budget by more than its input batch. The join is measured at rest: a
//! buffer that doubles is charged its growth, and while `realloc` copies
//! it the old block (up to half the budget) is live too, uncharged.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use pscale_exec::error::SqlState;
use pscale_exec::expr::{AggExpr, AggFunc, Expr};
use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::{Context, build, collect};
use pscale_exec::plan::TableRef;
use pscale_exec::plan::{JoinKind, PhysicalPlan, SortKey};
use pscale_exec::scalar::eval::Env;
use pscale_exec::testgen::source::MemSource;
use pscale_exec::testgen::suite;
use pscale_exec::types::{Datum, Field, SqlType};

/// Counts live heap bytes and their peak.
struct Peak;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
/// The peak of bytes held at rest: a buffer moved by `realloc` counts once.
static SETTLED: AtomicUsize = AtomicUsize::new(0);

fn add(n: usize) {
    let now = LIVE.fetch_add(n, Ordering::Relaxed) + n;
    PEAK.fetch_max(now, Ordering::Relaxed);
    SETTLED.fetch_max(now, Ordering::Relaxed);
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
        let now = LIVE.fetch_add(new, Ordering::Relaxed) + new;
        PEAK.fetch_max(now, Ordering::Relaxed);
        // SAFETY: the caller's contract, passed on.
        let q = unsafe { System.realloc(p, l, new) };
        let now = LIVE.fetch_sub(l.size(), Ordering::Relaxed) - l.size();
        SETTLED.fetch_max(now, Ordering::Relaxed);
        q
    }
}

#[global_allocator]
static GLOBAL: Peak = Peak;

/// The counters are process-wide: one test measures at a time.
static SERIAL: Mutex<()> = Mutex::new(());

/// Room for the scan's batch and the operators' small scratch.
const SLACK: usize = 512 * 1024;

#[test]
fn a_group_table_never_takes_memory_past_its_budget() {
    let _one = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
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
            interrupt: None,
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

/// Aggregates that keep every row to sort it: what they keep, its order and
/// what they make of it are charged first, whether the query has the room
/// or not.
#[test]
fn gathered_rows_never_take_memory_past_the_budget() {
    let _one = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let t = suite::table();
    let src = suite::source(&t, 300_000);
    // SELECT array_agg(id ORDER BY s DESC), string_agg(s, s ORDER BY id) FROM t.
    let (id, s) = (Expr::Column(0), Expr::Column(1));
    let mut ids = AggExpr::new(AggFunc::ArrayAgg, Some(id.clone()));
    ids.order = vec![SortKey::desc(s.clone())];
    let mut strings = AggExpr::new(AggFunc::StringAgg, Some(s.clone()));
    strings.second = Some(s);
    strings.order = vec![SortKey::asc(id)];
    let plan = PhysicalPlan::HashAggregate {
        input: Box::new(PhysicalPlan::SeqScan {
            table: t.clone(),
            projection: vec![0, 4],
            filter: None,
        }),
        group_by: vec![],
        aggs: vec![(ids, "ids".into()), (strings, "strings".into())],
    };
    let mut fits = Vec::new();
    for mib in [1, 4, 12, 24, 32, 48, 128] {
        let limit = mib << 20;
        let budget = MemoryBudget::new(limit);
        let cx = Context {
            env: Env::default(),
            source: &src,
            interrupt: None,
        };
        let base = LIVE.load(Ordering::Relaxed);
        SETTLED.store(base, Ordering::Relaxed);
        let r = build(&plan, &budget).and_then(|mut op| collect(op.as_mut(), &cx));
        let held = SETTLED.load(Ordering::Relaxed) - base;
        if let Err(e) = &r {
            assert_eq!(e.state, SqlState::OutOfMemory);
        }
        fits.push(r.is_ok());
        assert!(
            held <= limit + SLACK,
            "budget {mib} MiB: the query held {held} bytes"
        );
        assert_eq!(budget.used(), 0);
    }
    assert!(!fits[2] && fits[6], "{fits:?}");
}

/// `SELECT id, max(s) FROM t GROUP BY id` over 20,000 rows of 1 KB strings:
/// the kept strings, not the table, pass the budget, and are charged
/// before they are copied.
#[test]
fn kept_strings_never_take_memory_past_the_budget() {
    let _one = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let t = TableRef {
        id: 2,
        name: "w".into(),
        columns: vec![
            Field::new("id", SqlType::INT8, false),
            Field::new("s", SqlType::TEXT, false),
        ],
        primary_key: vec![0],
    };
    let rows: Vec<Vec<Datum>> = (0..20_000)
        .map(|i| vec![Datum::Int8(i), Datum::Text("x".repeat(1_000).into())])
        .collect();
    let mut src = MemSource::new();
    src.insert(&t, &rows).unwrap();
    let plan = PhysicalPlan::HashAggregate {
        input: Box::new(PhysicalPlan::SeqScan {
            table: t.clone(),
            projection: vec![0, 1],
            filter: None,
        }),
        group_by: vec![(Expr::Column(0), "id".into())],
        aggs: vec![(
            AggExpr::new(AggFunc::Max, Some(Expr::Column(1))),
            "max".into(),
        )],
    };
    let limit = 4 << 20;
    let budget = MemoryBudget::new(limit);
    let cx = Context {
        env: Env::default(),
        source: &src,
        interrupt: None,
    };
    let base = LIVE.load(Ordering::Relaxed);
    PEAK.store(base, Ordering::Relaxed);
    let r = build(&plan, &budget).and_then(|mut op| collect(op.as_mut(), &cx));
    let peak = PEAK.load(Ordering::Relaxed) - base;
    assert_eq!(r.unwrap_err().state, SqlState::OutOfMemory);
    // One scan batch of 1 KB strings (2,048 × 1 KB) is the slack. Without
    // the charge for kept strings the query held 8.5 MB.
    assert!(
        peak <= limit + 2_048 * 1_000 + SLACK,
        "the query held {peak} bytes"
    );
}

/// `SELECT count(DISTINCT id), count(DISTINCT s) FROM t`: one group, every
/// value new, so the `DISTINCT` sets alone pass the budget, charged before
/// they grow.
#[test]
fn a_distinct_set_never_takes_memory_past_its_budget() {
    let _one = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let t = suite::table();
    let src = suite::source(&t, 300_000);
    let distinct = |c: usize| {
        let mut a = AggExpr::new(AggFunc::Count, Some(Expr::Column(c)));
        a.distinct = true;
        (a, format!("d{c}"))
    };
    let plan = PhysicalPlan::HashAggregate {
        input: Box::new(PhysicalPlan::SeqScan {
            table: t.clone(),
            projection: vec![0, 4],
            filter: None,
        }),
        group_by: vec![],
        aggs: vec![distinct(0), distinct(1)],
    };
    for limit in [1 << 20, 3 << 20, 7 << 20] {
        let budget = MemoryBudget::new(limit);
        let cx = Context {
            env: Env::default(),
            source: &src,
            interrupt: None,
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
        assert_eq!(budget.used(), 0);
    }
}

/// `SELECT id FROM l WHERE id IN (SELECT id FROM t)` as a hash semi join
/// over 300,000 build rows: the table's heads, links and hashes are
/// charged before they are taken, under every budget from too small to
/// enough. Measured at rest: while a doubling column moves, its old block
/// is live too (up to half the budget, in `realloc`'s copy), which no
/// budget charges, as Postgres's `repalloc` is not charged.
#[test]
fn a_hash_join_table_never_takes_memory_past_its_budget() {
    let _one = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let t = suite::table();
    let mut src = suite::source(&t, 300_000);
    let l = TableRef {
        id: 2,
        name: "l".into(),
        columns: vec![Field::new("id", SqlType::INT8, false)],
        primary_key: vec![0],
    };
    let probe: Vec<Vec<Datum>> = (0..10).map(|i| vec![Datum::Int8(i)]).collect();
    src.insert(&l, &probe).unwrap();
    let scan = |table: &TableRef| PhysicalPlan::SeqScan {
        table: table.clone(),
        projection: vec![0],
        filter: None,
    };
    let plan = PhysicalPlan::HashJoin {
        left: Box::new(scan(&l)),
        right: Box::new(scan(&t)),
        kind: JoinKind::Semi,
        keys: vec![(Expr::Column(0), Expr::Column(0))],
        residual: None,
    };
    let mut fitted = false;
    for limit in (2..=16).map(|m| m << 20) {
        let budget = MemoryBudget::new(limit);
        let cx = Context {
            env: Env::default(),
            source: &src,
            interrupt: None,
        };
        let base = LIVE.load(Ordering::Relaxed);
        SETTLED.store(base, Ordering::Relaxed);
        let r = build(&plan, &budget).and_then(|mut op| collect(op.as_mut(), &cx));
        let peak = SETTLED.load(Ordering::Relaxed) - base;
        match r {
            Ok(_) => fitted = true,
            Err(e) => assert_eq!(e.state, SqlState::OutOfMemory),
        }
        assert!(
            peak <= limit + SLACK,
            "budget {limit}: the query held {peak} bytes"
        );
        assert_eq!(budget.used(), 0);
    }
    assert!(fitted, "16 MiB holds the table");
}
