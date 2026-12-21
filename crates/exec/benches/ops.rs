//! The operator suite over `t(id int8, k int4, g int4, v float8, s text)`,
//! 10⁶ rows, about 10% nulls in `k`, `v` and `s`, read from encoded row
//! values in memory. Reports time per input row (criterion); the streaming
//! pipeline also asserts its allocations per batch (AC-70).
//!
//! The same queries on Postgres 17 are timed by `scripts/exec-vs-pg.sh`.

use std::alloc::System;
use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use pscale_exec::batch::Batch;
use pscale_exec::expr::{BinaryOp, Expr};
use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::{Context, build};
use pscale_exec::plan::{PhysicalPlan, SortKey, TableRef};
use pscale_exec::scalar::eval::Env;
use pscale_exec::testgen::source::MemSource;
use pscale_exec::types::{Datum, Field, SqlType};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

const ROWS: usize = 1_000_000;

/// Allocations a scan, filter and project pipeline may make per batch
/// once warm (AC-70).
const ALLOCS_PER_BATCH: f64 = 2.0;

fn table() -> TableRef {
    TableRef {
        id: 1,
        name: "t".into(),
        columns: vec![
            Field::new("id", SqlType::INT8, false),
            Field::new("k", SqlType::INT4, true),
            Field::new("g", SqlType::INT4, false),
            Field::new("v", SqlType::FLOAT8, true),
            Field::new("s", SqlType::TEXT, true),
        ],
        primary_key: vec![0],
    }
}

fn source(t: &TableRef) -> MemSource {
    let mut x = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let mut rows = Vec::with_capacity(ROWS);
    for i in 0..ROWS {
        let r = next();
        let null = |bit: u32| (r >> bit).is_multiple_of(10);
        rows.push(vec![
            Datum::Int8(i as i64),
            if null(40) {
                Datum::Null
            } else {
                Datum::Int4((r % 1_000) as i32)
            },
            Datum::Int4(((r >> 10) % 1_000) as i32),
            if null(44) {
                Datum::Null
            } else {
                Datum::Float8((r >> 11) as f64 / (1u64 << 53) as f64)
            },
            if null(48) {
                Datum::Null
            } else {
                Datum::Text(format!("s{:05}", (r >> 20) % 100_000).into())
            },
        ]);
    }
    let mut src = MemSource::new();
    src.insert(t, &rows).unwrap();
    src
}

/// Runs `plan` to the end and returns the live rows it produced.
fn drain(plan: &PhysicalPlan, src: &MemSource, out: &mut Batch) -> usize {
    let budget = MemoryBudget::new(1 << 30);
    let cx = Context {
        env: Env::default(),
        source: src,
    };
    let mut op = build(plan, &budget).unwrap();
    let mut n = 0;
    while op.next(&cx, out).unwrap() {
        n += out.rows();
    }
    n
}

fn plans(t: &TableRef) -> Vec<(&'static str, PhysicalPlan)> {
    let scan = |projection: Vec<usize>, filter: Option<Expr>| {
        Box::new(PhysicalPlan::SeqScan {
            table: t.clone(),
            projection,
            filter,
        })
    };
    let by_v = vec![SortKey::asc(Expr::Column(1)), SortKey::asc(Expr::Column(0))];
    vec![
        // SELECT id, v * 2 FROM t WHERE k < 500
        (
            "scan_filter_project",
            PhysicalPlan::Project {
                input: scan(
                    vec![0, 3],
                    Some(Expr::Column(1).binary(BinaryOp::Lt, Expr::lit(Datum::Int4(500)))),
                ),
                exprs: vec![
                    (Expr::Column(0), "id".into()),
                    (
                        Expr::Column(1).binary(BinaryOp::Mul, Expr::lit(Datum::Float8(2.0))),
                        "v2".into(),
                    ),
                ],
            },
        ),
        // SELECT id, v FROM t ORDER BY v, id
        (
            "sort_1m",
            PhysicalPlan::Sort {
                input: scan(vec![0, 3], None),
                keys: by_v.clone(),
            },
        ),
        // SELECT id, v FROM t ORDER BY v, id LIMIT 100
        (
            "top_100",
            PhysicalPlan::Limit {
                input: Box::new(PhysicalPlan::Sort {
                    input: scan(vec![0, 3], None),
                    keys: by_v,
                }),
                limit: Some(Expr::lit(Datum::Int8(100))),
                offset: None,
            },
        ),
    ]
}

/// Counts allocations per batch once the pipeline is warm: the first
/// batches size its buffers, the rest must reuse them (AC-70).
fn check_allocations(plan: &PhysicalPlan, src: &MemSource) {
    const WARM: usize = 8;
    let budget = MemoryBudget::new(1 << 30);
    let cx = Context {
        env: Env::default(),
        source: src,
    };
    let mut op = build(plan, &budget).unwrap();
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
    assert!(
        per <= ALLOCS_PER_BATCH,
        "scan_filter_project allocated {per} times per batch, budget {ALLOCS_PER_BATCH}"
    );
}

fn bench(c: &mut Criterion) {
    let t = table();
    let src = source(&t);
    let plans = plans(&t);
    check_allocations(&plans[0].1, &src);
    let mut g = c.benchmark_group("ops");
    g.sample_size(10);
    g.throughput(Throughput::Elements(ROWS as u64));
    let mut out = Batch::empty();
    for (name, plan) in &plans {
        g.bench_function(*name, |b| b.iter(|| black_box(drain(plan, &src, &mut out))));
    }
    g.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
