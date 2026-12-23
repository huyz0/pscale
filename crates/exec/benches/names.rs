//! `name`, `"char"` and texts in other encodings, per row, against Postgres
//! (`scripts/exec-funcs-vs-pg.sh`), with the allocations each may make.

use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use pscale_exec::batch::{BATCH_ROWS, Batch, Column, Sel};
use pscale_exec::eval::eval;
use pscale_exec::expr::{BinaryOp, Expr, Func};
use pscale_exec::scalar::eval::Env;
use pscale_exec::types::{Datum, SqlType, TypeKind};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<std::alloc::System> = &INSTRUMENTED_SYSTEM;

fn bench(c: &mut Criterion) {
    let rows = 0..BATCH_ROWS as i64;
    let made = |f: &dyn Fn(i64) -> Datum| rows.clone().map(f).collect::<Vec<Datum>>();
    let text = |s: String| Datum::Text(s.into());
    // The script's columns `nm`, `nl`, `nc` and `nb`.
    let short = made(&|r| text(format!("orders_{}", r * 7919 % 100_003)));
    let long = made(&|r| text(format!("{}{r}", "pg_index_é".repeat(7))));
    let chars = made(&|r| Datum::Word(TypeKind::Char, 65 + r % 26));
    let bytes = made(&|r| Datum::Bytea(format!("{}{r}", "café ".repeat(8)).into_bytes().into()));
    let of = SqlType::of;
    let col = Expr::Column;
    let column = |ty: SqlType, d: &[Datum]| Column::from_datums(ty, d).unwrap();
    let b = Batch::new(
        vec![
            column(of(TypeKind::Name), &short),
            column(SqlType::TEXT, &long),
            column(of(TypeKind::Char), &chars),
            column(of(TypeKind::Bytea), &bytes),
            column(of(TypeKind::Varchar), &short),
        ],
        BATCH_ROWS,
    );
    let f = |oid: u32, args: Vec<Expr>| Expr::Func {
        func: Func::by_oid(oid).unwrap(),
        args,
    };
    let lit = |s: &str| Expr::lit(Datum::Text(s.into()));
    let as_text = |c: usize| col(c).cast(SqlType::TEXT);
    let f_char = Expr::lit(Datum::Word(TypeKind::Char, 70));
    let cases = [
        ("name_cut", col(1).cast(of(TypeKind::Name))),
        ("name_eq", as_text(0).binary(BinaryOp::Eq, lit("orders_50"))),
        (
            "name_like",
            as_text(0).binary(BinaryOp::Like, lit("%\\_50%")),
        ),
        (
            "varchar_lt",
            as_text(4).binary(BinaryOp::Lt, lit("orders_50")),
        ),
        ("char_out", col(2).cast(SqlType::TEXT)),
        ("char_eq", col(2).binary(BinaryOp::Eq, f_char)),
        ("char_int", col(2).cast(SqlType::INT4)),
        ("convert_from", f(1714, vec![col(3), lit("UTF8")])),
        ("convert_to", f(1717, vec![col(1), lit("LATIN1")])),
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
