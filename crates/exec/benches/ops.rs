//! The operator suite over `t(id int8, k int4, g int4, v float8, s text)`,
//! 10⁶ rows, about 10% nulls in `k`, `v` and `s`, read from encoded row
//! values in memory (`testgen::suite`). Reports time per input row
//! (criterion); `tests/allocs.rs` holds the allocations per batch (AC-70).
//!
//! The same queries on Postgres 17 are timed by `scripts/exec-vs-pg.sh`.

use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use pscale_exec::batch::Batch;
use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::{Context, build};
use pscale_exec::plan::PhysicalPlan;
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

criterion_group!(benches, bench);
criterion_main!(benches);
