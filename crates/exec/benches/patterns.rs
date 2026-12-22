//! Operators and functions of regular expressions, per row, against Postgres
//! (`scripts/exec-funcs-vs-pg.sh`), with the allocations each may make.

use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use pscale_exec::arrays::{ArrayFunc, ArrayOp};
use pscale_exec::batch::{BATCH_ROWS, Batch, Column, Sel};
use pscale_exec::eval::eval;
use pscale_exec::expr::{Expr, Func};
use pscale_exec::scalar::eval::{Env, Patterns};
use pscale_exec::types::{Datum, SqlType, TypeKind};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<std::alloc::System> = &INSTRUMENTED_SYSTEM;

/// The function `oid` of the text column, a pattern and more.
fn f(oid: u32, more: &[&str]) -> Expr {
    let more = more.iter().map(|t| Expr::lit(Datum::Text((*t).into())));
    let args = std::iter::once(Expr::Column(0)).chain(more).collect();
    if let Some(func) = Func::by_oid(oid) {
        return Expr::Func { func, args };
    }
    Expr::Array {
        op: ArrayOp::Call(ArrayFunc::by_oid(oid).unwrap()),
        args,
        ty: SqlType::of(TypeKind::Text.array().unwrap()),
    }
}

fn bench(c: &mut Criterion) {
    // The script's column `t`.
    let rows: Vec<Datum> = (0..BATCH_ROWS)
        .map(|r| {
            let t = format!("Row {} of the TABLE, {}", r * 7919 % 100_003, r % 97);
            Datum::Text(t.into())
        })
        .collect();
    let b = Batch::new(
        vec![Column::from_datums(SqlType::TEXT, &rows).unwrap()],
        BATCH_ROWS,
    );
    let patterns = Patterns::new(None);
    let env = Env {
        patterns: Some(&patterns),
        ..Env::default()
    };
    let cases = [
        ("re_literal", f(1254, &["99 of"])),
        ("re_digits", f(1254, &["[0-9]{5}"])),
        ("re_icase", f(1238, &["table, 7"])),
        ("re_similar", f(1254, &["^(?:Row .*[17]7)$"])),
        ("re_substring", f(2073, &["([0-9]+) of"])),
        ("re_replace", f(2284, &["[0-9]+", "#"])),
        (
            "re_replace_all",
            f(2285, &["([a-z])([a-z])", "\\2\\1", "g"]),
        ),
        ("re_count", f(6254, &["[a-z]+"])),
        ("re_match", f(3396, &["([0-9]+) of the ([A-Z]+)"])),
        ("re_split", f(2767, &["\\s+"])),
    ];
    let mut g = c.benchmark_group("funcs");
    g.throughput(Throughput::Elements(BATCH_ROWS as u64));
    for (name, e) in &cases {
        let run = || black_box(eval(e, &b, Sel::All(b.len), &env).unwrap());
        run();
        // The columns, whatever the rows; the pattern is kept.
        let region = Region::new(GLOBAL);
        (0..100).for_each(|_| drop(run()));
        let per = region.change().allocations as f64 / 100.0;
        assert!(per <= 24.0, "{name} allocated {per} times per batch");
        g.bench_function(*name, |x| x.iter(run));
    }
    g.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
