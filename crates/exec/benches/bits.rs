//! Functions of bit strings, per row, against Postgres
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

fn value(s: &str, kind: TypeKind) -> Datum {
    let e = Expr::Cast {
        arg: Expr::lit(Datum::Text(s.into())).into(),
        to: SqlType::of(kind),
    };
    let one = Batch::new(vec![], 1);
    let v = eval(&e, &one, Sel::All(1), &Env::default()).unwrap();
    let c = v.into_column(1, Sel::All(1), &Env::default()).unwrap();
    c.datum(0)
}

fn f(oid: u32, args: Vec<Expr>) -> Expr {
    let func = Func::by_oid(oid).unwrap();
    Expr::Func { func, args }
}

fn bench(c: &mut Criterion) {
    use TypeKind::{Bit, Text, Varbit};
    // The script's columns `bi` and `bl`, and those as texts.
    let text = |n: usize, times: usize| format!("{n:024b}").repeat(times);
    let column = |times: usize, kind: TypeKind| {
        let texts = (0..BATCH_ROWS).map(|r| text(r * 7919 % 100_003, times));
        let rows: Vec<Datum> = texts.map(|t| value(&t, kind)).collect();
        Column::from_datums(SqlType::of(kind), &rows).unwrap()
    };
    let columns = [(1, Bit), (21, Varbit), (1, Text), (21, Text)];
    let b = Batch::new(
        columns.map(|(times, kind)| column(times, kind)).into(),
        BATCH_ROWS,
    );
    let col = Expr::Column;
    let int = |v: i32| Expr::lit(Datum::Int4(v));
    let bit = |s: &str| Expr::lit(value(s, Bit));
    let cast = |i: usize, to: SqlType| Expr::Cast {
        arg: col(i).into(),
        to,
    };
    let of_length = SqlType {
        typmod: 32,
        ..SqlType::of(Bit)
    };
    let cases = [
        ("bit_out", cast(0, SqlType::TEXT)),
        ("bits_out", cast(1, SqlType::TEXT)),
        ("bit_in", cast(2, SqlType::of(Bit))),
        ("bits_in", cast(3, SqlType::of(Varbit))),
        ("bit_and", f(1673, vec![col(0), bit("x0f0f0f")])),
        ("bits_xor", f(1675, vec![col(1), col(1)])),
        ("bits_not", f(1676, vec![col(1)])),
        ("bits_shift", f(1677, vec![col(1), int(13)])),
        ("bit_cat", f(1679, vec![col(0), bit("101")])),
        ("bits_cat", f(1679, vec![bit("101"), col(1)])),
        ("bits_part", f(1680, vec![col(1), int(14), int(100)])),
        ("bits_count", f(6162, vec![col(1)])),
        ("bits_find", f(1698, vec![col(1), bit("1111111111")])),
        ("bit_int", f(1684, vec![col(0)])),
        ("bit_length", cast(0, of_length)),
        ("bit_lt", col(0).binary(BinaryOp::Lt, bit("x0f0f0f"))),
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
