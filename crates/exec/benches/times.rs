//! Time, zone and interval functions, casts and texts over a batch, with
//! the allocations each may make.

use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use pscale_exec::batch::{BATCH_ROWS, Batch, Column, Sel};
use pscale_exec::eval::eval;
use pscale_exec::expr::Expr;
use pscale_exec::scalar::Style;
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::tz::Zone;
use pscale_exec::testgen::call;
use pscale_exec::types::{Datum, Interval, SqlType, TypeKind};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<std::alloc::System> = &INSTRUMENTED_SYSTEM;

/// `s timestamp, z timestamptz, v interval, st text, vt text` of row `i`,
/// the rows of `create table fb as select` in `scripts/exec-funcs-vs-pg.sh`.
fn batch(env: &Env<'_>) -> Batch {
    let mut cols = [const { Vec::new() }; 3];
    for i in 0..BATCH_ROWS as i64 {
        let n = i * 7919 % 100_003;
        let micros = n * 7_654_321_987;
        cols[0].push(Datum::Timestamp(micros));
        cols[1].push(Datum::TimestampTz(micros));
        cols[2].push(Datum::Interval(Interval {
            months: (n % 30) as i32,
            days: (n % 40) as i32,
            micros: n * 1_234_567,
        }));
    }
    let types = [SqlType::TIMESTAMP, SqlType::TIMESTAMPTZ, SqlType::INTERVAL];
    let cols = cols.iter().zip(types);
    let mut cols: Vec<Column> = cols
        .map(|(d, ty)| Column::from_datums(ty, d).unwrap())
        .collect();
    let b = Batch::new(cols.clone(), BATCH_ROWS);
    for column in [1, 2] {
        let text = Expr::Column(column).cast(SqlType::TEXT);
        let all = Sel::All(b.len);
        let text = eval(&text, &b, all, env).unwrap();
        cols.push(text.into_column(b.len, all, env).unwrap());
    }
    Batch::new(cols, BATCH_ROWS)
}

fn bench(c: &mut Criterion) {
    use TypeKind::{Float8, Interval as Span, Text, Timestamp, TimestampTz};
    let env = Env {
        style: &Style {
            zone: Zone::named(b"America/New_York").unwrap(),
            ..Style::default()
        },
        ..Env::default()
    };
    let b = batch(&env);
    let [s, z, v, st, vt] = [0, 1, 2, 3, 4].map(Expr::Column);
    let day = Expr::lit(Datum::Interval(Interval {
        days: 1,
        ..Interval::default()
    }));
    let half = Expr::lit(Datum::Float8(1.5));
    let then = Expr::lit(Datum::Timestamp(0));
    let quarter = Expr::lit(Datum::Interval(Interval {
        micros: 900_000_000,
        ..Interval::default()
    }));
    let unit = |name: &str| Expr::lit(Datum::Text(name.into()));
    let tokyo = Expr::lit(Datum::Text("Asia/Tokyo".into()));
    let cases: Vec<(&str, Expr)> = vec![
        (
            "ts_pl_interval",
            call(
                "timestamp_pl_interval",
                &[Timestamp, Span],
                vec![s.clone(), v.clone()],
            ),
        ),
        (
            "tstz_pl_day",
            call(
                "timestamptz_pl_interval",
                &[TimestampTz, Span],
                vec![z.clone(), day],
            ),
        ),
        (
            "ts_mi",
            call(
                "timestamp_mi",
                &[Timestamp, Timestamp],
                vec![s.clone(), then.clone()],
            ),
        ),
        (
            "interval_mul",
            call("interval_mul", &[Span, Float8], vec![v.clone(), half]),
        ),
        (
            "at_zone",
            call("timezone", &[Text, TimestampTz], vec![tokyo, z.clone()]),
        ),
        (
            "extract_hour",
            call("extract", &[Text, Timestamp], vec![unit("hour"), s.clone()]),
        ),
        (
            "extract_epoch",
            call(
                "extract",
                &[Text, TimestampTz],
                vec![unit("epoch"), z.clone()],
            ),
        ),
        (
            "part_dow",
            call(
                "date_part",
                &[Text, Timestamp],
                vec![unit("dow"), s.clone()],
            ),
        ),
        (
            "part_week",
            call(
                "date_part",
                &[Text, Timestamp],
                vec![unit("week"), s.clone()],
            ),
        ),
        (
            "trunc_hour",
            call(
                "date_trunc",
                &[Text, Timestamp],
                vec![unit("hour"), s.clone()],
            ),
        ),
        (
            "trunc_day_tz",
            call(
                "date_trunc",
                &[Text, TimestampTz],
                vec![unit("day"), z.clone()],
            ),
        ),
        (
            "trunc_month",
            call(
                "date_trunc",
                &[Text, Timestamp],
                vec![unit("month"), s.clone()],
            ),
        ),
        (
            "date_bin",
            call(
                "date_bin",
                &[Span, Timestamp, Timestamp],
                vec![quarter, s.clone(), then.clone()],
            ),
        ),
        (
            "age",
            call(
                "age",
                &[Timestamp, Timestamp],
                vec![s.clone(), then.clone()],
            ),
        ),
        ("tstz_date", z.clone().cast(SqlType::DATE)),
        ("ts_tstz", s.cast(SqlType::TIMESTAMPTZ)),
        ("tstz_out", z.cast(SqlType::TEXT)),
        ("tstz_in", st.cast(SqlType::TIMESTAMPTZ)),
        ("interval_out", v.cast(SqlType::TEXT)),
        ("interval_in", vt.cast(SqlType::INTERVAL)),
    ];
    let mut g = c.benchmark_group("funcs");
    g.throughput(Throughput::Elements(b.len as u64));
    for (name, e) in cases {
        let mut run = || {
            black_box(eval(&e, &b, Sel::All(b.len), &env).unwrap());
        };
        let region = Region::new(GLOBAL);
        (0..100).for_each(|_| run());
        let per = region.change().allocations as f64 / 100.0;
        assert!(per <= 24.0, "{name} allocated {per} times per batch");
        g.bench_function(name, |bn| bn.iter(&mut run));
    }
    g.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
