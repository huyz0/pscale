//! Numbers and times shown and read by a template, per row, against
//! Postgres (`scripts/exec-funcs-vs-pg.sh`), with the allocations each may make.

use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use pscale_exec::batch::{BATCH_ROWS, Batch, Column, Sel};
use pscale_exec::eval::{Val, eval};
use pscale_exec::expr::Expr;
use pscale_exec::scalar::Style;
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::tz::Zone;
use pscale_exec::testgen::call;
use pscale_exec::types::{Datum, Numeric, SqlType, TypeKind};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<std::alloc::System> = &INSTRUMENTED_SYSTEM;

fn text(t: &str) -> Expr {
    Expr::lit(Datum::Text(t.into()))
}

/// The columns of the script's table: an integer, a float, a price and a
/// time, then what templates made of the last two.
fn batch(env: &Env<'_>) -> Batch {
    let n = |r: usize| (r as i64) * 7919 % 100_003;
    let column = |kind, f: &dyn Fn(i64) -> Datum| {
        Column::from_datums(
            SqlType::of(kind),
            &(0..BATCH_ROWS).map(|r| f(n(r))).collect::<Vec<_>>(),
        )
        .unwrap()
    };
    let mut cols = vec![
        column(TypeKind::Int4, &|n| Datum::Int4(n as i32)),
        column(TypeKind::Float8, &|n| Datum::Float8(n as f64 / 64.0)),
        column(TypeKind::Numeric, &|n| {
            Datum::Numeric(Numeric {
                mantissa: n.into(),
                scale: 2,
            })
        }),
        column(TypeKind::TimestampTz, &|n| {
            Datum::TimestampTz(n * 7_654_321_987)
        }),
    ];
    for (column, kind, t) in [
        (2, TypeKind::Numeric, "FM99,999.00"),
        (3, TypeKind::TimestampTz, "YYYY-MM-DD HH24:MI:SS"),
    ] {
        let e = call(
            "to_char",
            &[kind, TypeKind::Text],
            vec![Expr::Column(column), text(t)],
        );
        let b = Batch::new(cols.clone(), BATCH_ROWS);
        match eval(&e, &b, Sel::All(b.len), env).unwrap() {
            Val::Col(c) => cols.push(c.into_owned()),
            Val::Const(..) => unreachable!("its argument is a column"),
        }
    }
    Batch::new(cols, BATCH_ROWS)
}

fn bench(c: &mut Criterion) {
    let style = Style {
        zone: Zone::named(b"America/New_York").unwrap(),
        ..Style::default()
    };
    let env = Env {
        style: &style,
        ..Env::default()
    };
    let b = batch(&env);
    let of = |name, kind, column, t: &str| {
        call(
            name,
            &[kind, TypeKind::Text],
            vec![Expr::Column(column), text(t)],
        )
    };
    let day = "YYYY-MM-DD";
    let time = "YYYY-MM-DD HH24:MI:SS";
    let cases = [
        ("char_int", of("to_char", TypeKind::Int4, 0, "000000")),
        (
            "char_float",
            of("to_char", TypeKind::Float8, 1, "99,999.99"),
        ),
        (
            "char_price",
            of("to_char", TypeKind::Numeric, 2, "FM99,999.00"),
        ),
        ("char_day", of("to_char", TypeKind::TimestampTz, 3, day)),
        ("char_time", of("to_char", TypeKind::TimestampTz, 3, time)),
        (
            "char_words",
            of("to_char", TypeKind::TimestampTz, 3, "FMDay, DD Mon YYYY"),
        ),
        ("to_number", of("to_number", TypeKind::Text, 4, "99G999D99")),
        ("to_date", of("to_date", TypeKind::Text, 5, day)),
        ("to_timestamp", of("to_timestamp", TypeKind::Text, 5, time)),
    ];
    let mut g = c.benchmark_group("funcs");
    g.throughput(Throughput::Elements(BATCH_ROWS as u64));
    for (name, e) in &cases {
        let run = || black_box(eval(e, &b, Sel::All(b.len), &env).unwrap());
        // The template and the columns, whatever the rows.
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
