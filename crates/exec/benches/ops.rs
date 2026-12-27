//! The operator suite over `t(id int8, k int4, g int4, v float8, s text)`,
//! 10⁶ rows, about 10% nulls in `k`, `v` and `s`, read from encoded row
//! values in memory (`testgen::suite`). Reports time per input row
//! (criterion); `tests/allocs.rs` holds the allocations per batch (AC-70).
//! `helpers/<n>` is a query with `n` threads that help its own.
//!
//! The same queries on Postgres 17 are timed by `scripts/exec-vs-pg.sh`.

use std::hint::black_box;
use std::sync::Arc;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use pscale_exec::batch::Batch;
use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::{Context, Helpers, Pool, Ready, Run, Settings, build};
use pscale_exec::plan::{PhysicalPlan, Query};
use pscale_exec::scalar::eval::Env;
use pscale_exec::testgen::source::MemSource;
use pscale_exec::testgen::suite;

const ROWS: usize = 1_000_000;

/// Runs `plan` to the end and returns the live rows it produced.
fn drain(plan: &PhysicalPlan, src: &MemSource, out: &mut Batch) -> usize {
    let budget = MemoryBudget::new(1 << 30);
    let cx = Context {
        env: Env::default(),
        source: src,
        interrupt: None,
    };
    let mut op = build(plan, &budget).unwrap();
    let mut n = 0;
    while op.next(&cx, out).unwrap() {
        n += out.rows();
    }
    n
}

fn bench(c: &mut Criterion) {
    let t = suite::table();
    let src = suite::source(&t, ROWS);
    let plans = suite::queries(&t);
    let mut g = c.benchmark_group("ops");
    g.sample_size(10);
    g.throughput(Throughput::Elements(ROWS as u64));
    let mut out = Batch::empty();
    for (name, plan) in &plans {
        g.bench_function(*name, |b| b.iter(|| black_box(drain(plan, &src, &mut out))));
    }
    g.finish();
}

/// The same as a query of its own that up to `n` threads of `pool` help.
fn helped(plan: &Arc<Ready>, src: &Arc<MemSource>, pool: &Arc<Pool>, n: usize) -> usize {
    let settings = Settings {
        params: [].into(),
        style: Default::default(),
        now: None,
        session: None,
        budget: MemoryBudget::new(1 << 30),
        interrupt: None,
        helpers: Some(Helpers::new(Arc::clone(pool) as _, n)),
        watch: None,
        learns: None,
    };
    let mut run = Run::new(Arc::clone(plan), settings, Arc::clone(src) as _).unwrap();
    let mut out = Batch::empty();
    let mut rows = 0;
    while run.next(&mut out).unwrap() {
        rows += out.rows();
    }
    rows
}

fn helpers(c: &mut Criterion) {
    let t = suite::table();
    let src = Arc::new(suite::source(&t, ROWS).with_parts(16 << 10));
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    let pool = Arc::new(Pool::new(cores, |wait| wait()));
    pool.enter();
    std::thread::scope(|s| {
        for _ in 1..cores {
            s.spawn(|| pool.run());
        }
        for (name, plan) in suite::queries(&t) {
            if ![
                "scan_filter_project",
                "group_by_1k",
                "group_by_100k",
                "plain_agg",
                "hash_join_1m",
                "sort_1m",
            ]
            .contains(&name)
            {
                continue;
            }
            let query = Query {
                init: vec![],
                root: plan,
            };
            let plan = Arc::new(Ready::new(query));
            let mut g = c.benchmark_group(format!("helpers/{name}"));
            g.sample_size(10);
            g.throughput(Throughput::Elements(ROWS as u64));
            for n in 0..cores {
                g.bench_function(n.to_string(), |b| {
                    b.iter(|| black_box(helped(&plan, &src, &pool, n)))
                });
            }
            g.finish();
        }
        pool.close();
    });
}

criterion_group!(benches, bench, helpers);
criterion_main!(benches);
