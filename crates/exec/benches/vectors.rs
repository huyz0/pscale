//! Functions of pgvector's `vector`, per row of 128, 768 and 1,536 dimensions, against pgvector
//! (`scripts/exec-vectors-vs-pg.sh`), with the allocations each may make. The rows are few enough to
//! stay in the cache of a core: it is the functions that are timed, not the memory.

use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use pscale_exec::batch::{Batch, Column, Sel};
use pscale_exec::eval::eval;
use pscale_exec::expr::{BinaryOp, Expr, Func};
use pscale_exec::scalar::eval::Env;
use pscale_exec::testgen::Rng;
use pscale_exec::types::{Datum, SqlType, TypeKind};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<std::alloc::System> = &INSTRUMENTED_SYSTEM;

/// As many as the script has in Postgres.
const ROWS: usize = 128;

/// Elements in -1..1, of four decimals as the script's.
fn vector(dims: usize, rng: &mut Rng) -> Vec<f32> {
    (0..dims)
        .map(|_| (rng.below(20_001) as f32 - 10_000.0) / 10_000.0)
        .collect()
}

fn bench(c: &mut Criterion) {
    const VECTOR: SqlType = SqlType::of(TypeKind::Vector);
    let mut g = c.benchmark_group("vectors");
    g.throughput(Throughput::Elements(ROWS as u64));
    for dims in [128, 768, 1_536] {
        let mut rng = Rng::new(dims as u64);
        let datum = |v: &[f32]| {
            let bytes = v.iter().flat_map(|x| x.to_le_bytes());
            Datum::Packed(TypeKind::Vector, bytes.collect())
        };
        let rows: Vec<Vec<f32>> = (0..ROWS).map(|_| vector(dims, &mut rng)).collect();
        let vectors: Vec<Datum> = rows.iter().map(|v| datum(v)).collect();
        let texts: Vec<Datum> = rows
            .iter()
            .map(|v| Datum::Text(format!("{v:?}").replace(' ', "").into()))
            .collect();
        let columns = vec![
            Column::from_datums(VECTOR, &vectors).unwrap(),
            Column::from_datums(SqlType::TEXT, &texts).unwrap(),
        ];
        let b = Batch::new(columns, ROWS);
        let col = Expr::Column;
        let query = Expr::lit(datum(&vector(dims, &mut rng)));
        let f = |oid: u32, args: Vec<Expr>| {
            let func = Func::by_oid(oid).unwrap();
            Expr::Func { func, args }
        };
        let cast = |i: usize, to: SqlType| Expr::Cast {
            arg: col(i).into(),
            to,
        };
        let cases = [
            ("l2", f(9016, vec![col(0), query.clone()])),
            ("ip", f(9036, vec![col(0), query.clone()])),
            ("cosine", f(9018, vec![col(0), query.clone()])),
            // Of each row with itself: nothing is the same in two rows.
            ("cosines", f(9018, vec![col(0), col(0)])),
            ("l1", f(9019, vec![col(0), query.clone()])),
            ("norm", f(9021, vec![col(0)])),
            ("normalize", f(9022, vec![col(0)])),
            ("add", f(9024, vec![col(0), query.clone()])),
            ("lt", col(0).binary(BinaryOp::Lt, query.clone())),
            ("in", cast(1, VECTOR)),
            ("out", cast(0, SqlType::TEXT)),
        ];
        for (name, e) in &cases {
            let run = || black_box(eval(e, &b, Sel::All(b.len), &Env::default()).unwrap());
            run();
            // The columns, whatever the rows.
            let region = Region::new(GLOBAL);
            (0..5).for_each(|_| drop(run()));
            let per = region.change().allocations as f64 / 5.0;
            assert!(per <= 24.0, "{name}_{dims} allocated {per} times per batch");
            g.bench_function(format!("{name}_{dims}"), |x| x.iter(run));
        }
    }
    g.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
