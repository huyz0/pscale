//! Functions of `money`, per row, against Postgres
//! (`scripts/exec-funcs-vs-pg.sh`), with the allocations each may make.

use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use pscale_exec::batch::{BATCH_ROWS, Batch, Column, Sel};
use pscale_exec::eval::eval;
use pscale_exec::expr::{BinaryOp, Expr, Func};
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::money;
use pscale_exec::types::{Datum, SqlType, TypeKind};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<std::alloc::System> = &INSTRUMENTED_SYSTEM;

fn bench(c: &mut Criterion) {
    let cents = |v: i64| Datum::Word(TypeKind::Money, v);
    // The script's column `mo`, and it as text.
    let amounts = || (0..BATCH_ROWS as i64).map(|r| (r * 7919 % 100_003) * 12_345 - 99_999);
    let texts = amounts().map(|v| {
        let mut out = String::new();
        money::write(v, &mut out);
        Datum::Text(out.into())
    });
    let (rows, texts): (Vec<Datum>, Vec<Datum>) = (amounts().map(cents).collect(), texts.collect());
    let of = SqlType::of(TypeKind::Money);
    let b = Batch::new(
        vec![
            Column::from_datums(of, &rows).unwrap(),
            Column::from_datums(SqlType::TEXT, &texts).unwrap(),
        ],
        BATCH_ROWS,
    );
    let col = Expr::Column;
    let f = |oid: u32, args: Vec<Expr>| Expr::Func {
        func: Func::by_oid(oid).unwrap(),
        args,
    };
    let cases = [
        ("money_out", col(0).cast(SqlType::TEXT)),
        ("money_in", col(1).cast(of)),
        ("money_add", f(894, vec![col(0), col(0)])),
        ("money_int", f(864, vec![col(0), Expr::lit(Datum::Int4(3))])),
        (
            "money_float",
            f(896, vec![col(0), Expr::lit(Datum::Float8(1.1))]),
        ),
        ("money_div", f(3822, vec![col(0), Expr::lit(cents(300))])),
        ("money_numeric", col(0).cast(SqlType::NUMERIC)),
        ("money_words", f(935, vec![col(0)])),
        (
            "money_lt",
            col(0).binary(BinaryOp::Lt, Expr::lit(cents(50_000))),
        ),
    ];
    let mut g = c.benchmark_group("funcs");
    g.throughput(Throughput::Elements(BATCH_ROWS as u64));
    for (name, e) in &cases {
        let run = || black_box(eval(e, &b, Sel::All(b.len), &Env::default()).unwrap());
        run();
        // The columns, whatever the rows.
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
