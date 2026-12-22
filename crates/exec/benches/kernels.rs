//! Expression kernels over one 2,048-row batch: comparisons, arithmetic,
//! AND, LIKE and a whole filter. Reports time per row (criterion) and
//! allocations per batch, which must stay within the budget below.

use std::alloc::System;
use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use pscale_exec::batch::{BATCH_ROWS, Batch, Column, Sel};
use pscale_exec::eval::{eval, filter};
use pscale_exec::expr::{BinaryOp, Expr};
use pscale_exec::scalar::Style;
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::ops;
use pscale_exec::types::{Datum, Numeric, SqlType};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

/// Allocations one kernel may make per batch: its result's values.
const ALLOCS_PER_BATCH: usize = 1;

fn batch() -> Batch {
    let n = BATCH_ROWS;
    let mut x = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let mut i4 = Vec::new();
    let mut i8 = Vec::new();
    let mut f8 = Vec::new();
    let mut nu = Vec::new();
    let mut tx = Vec::new();
    let (mut ds, mut ts, mut dd, mut dt) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut f4, mut uu, mut bp, mut by, mut oi) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut ft, mut ut, mut bt) = (Vec::new(), Vec::new(), Vec::new());
    for _ in 0..n {
        let r = next();
        let price = (r % 1_000_000) as f64 / 100.0;
        f4.push(Datum::Float4(price as f32));
        ft.push(Datum::Text(price.to_string().into()));
        let u = (u128::from(r) << 64 | u128::from(next())).to_be_bytes();
        let mut text = String::new();
        ops::output(&Datum::Uuid(u), <&Style>::default(), &mut text);
        ut.push(Datum::Text(text.into()));
        uu.push(Datum::Uuid(u));
        bp.push(Datum::Bpchar(format!("{:<10}", r % 4_096).into()));
        bt.push(Datum::Text(format!("\\x{:032x}", u128::from(r)).into()));
        by.push(Datum::Bytea(u[..8].into()));
        oi.push(Datum::Oid((r % 100_000) as u32));
        i4.push(Datum::Int4((r % 1_000) as i32));
        i8.push(Datum::Int8((r >> 20) as i64 % 1_000_000));
        f8.push(Datum::Float8((r % 10_000) as f64 / 10_000.0));
        nu.push(Datum::Numeric(Numeric::from_i64((r % 100_000) as i64)));
        tx.push(Datum::Text(format!("{:x}-row", r % 4_096).into()));
        // 1990-01-01 plus up to 20,000 days, and a second of the day.
        let day = -3_652 + (r % 20_000) as i32;
        let us = i64::from(day) * 86_400_000_000 + (r >> 32) as i64 % 86_400 * 1_000_000;
        let mut text = String::new();
        ops::output(&Datum::Date(day), <&Style>::default(), &mut text);
        ds.push(Datum::Text(text.into()));
        let mut text = String::new();
        ops::output(&Datum::Timestamp(us), <&Style>::default(), &mut text);
        ts.push(Datum::Text(text.into()));
        dd.push(Datum::Date(day));
        dt.push(Datum::Timestamp(us));
    }
    let col = |ty, d: &[Datum]| Column::from_datums(ty, d).unwrap();
    Batch::new(
        vec![
            col(SqlType::INT4, &i4),
            col(SqlType::INT8, &i8),
            col(SqlType::FLOAT8, &f8),
            col(SqlType::NUMERIC, &nu),
            col(SqlType::TEXT, &tx),
            col(SqlType::TEXT, &ds),
            col(SqlType::TEXT, &ts),
            col(SqlType::DATE, &dd),
            col(SqlType::TIMESTAMP, &dt),
            col(SqlType::FLOAT4, &f4),
            col(SqlType::UUID, &uu),
            col(SqlType::bpchar(10), &bp),
            col(SqlType::BYTEA, &by),
            col(SqlType::OID, &oi),
            col(SqlType::TEXT, &ft),
            col(SqlType::TEXT, &ut),
            col(SqlType::TEXT, &bt),
        ],
        n,
    )
}

fn allocations(label: &str, budget: usize, mut f: impl FnMut()) {
    let region = Region::new(GLOBAL);
    for _ in 0..100 {
        f();
    }
    let per = region.change().allocations as f64 / 100.0;
    assert!(
        per <= budget as f64,
        "{label} allocated {per} times per batch, budget {budget}"
    );
}

fn bench(c: &mut Criterion) {
    let b = batch();
    let env = Env::default();
    let col = Expr::Column;
    let int = |v| Expr::lit(Datum::Int4(v));
    let cases: Vec<(&str, Expr)> = vec![
        ("cmp_i32_lt_const", col(0).binary(BinaryOp::Lt, int(500))),
        (
            "cmp_f64_gt_const",
            col(2).binary(BinaryOp::Gt, Expr::lit(Datum::Float8(0.5))),
        ),
        ("cmp_i64_col_col", col(1).binary(BinaryOp::Le, col(1))),
        (
            "neg_i64",
            Expr::Unary {
                op: pscale_exec::expr::UnaryOp::Neg,
                arg: Box::new(col(1)),
            },
        ),
        (
            "cast_i32_to_text",
            Expr::Cast {
                arg: Box::new(col(0)),
                to: SqlType::TEXT,
            },
        ),
        ("add_i64", col(1).binary(BinaryOp::Add, col(1))),
        ("mul_f64", col(2).binary(BinaryOp::Mul, col(2))),
        ("add_numeric", col(3).binary(BinaryOp::Add, col(3))),
        (
            "and_two_cmp",
            Expr::And(vec![
                col(0).binary(BinaryOp::Lt, int(500)),
                col(2).binary(BinaryOp::Gt, Expr::lit(Datum::Float8(0.5))),
            ]),
        ),
        ("date_in", col(5).cast(SqlType::DATE)),
        ("timestamp_in", col(6).cast(SqlType::TIMESTAMP)),
        ("date_out", col(7).cast(SqlType::TEXT)),
        ("timestamp_out", col(8).cast(SqlType::TEXT)),
        ("varchar_assign", col(4).assign_cast(SqlType::varchar(64))),
        ("varchar_cut", col(4).cast(SqlType::varchar(1))),
        ("cmp_f32_col_col", col(9).binary(BinaryOp::Lt, col(9))),
        ("add_f32", col(9).binary(BinaryOp::Add, col(9))),
        ("cmp_uuid_col_col", col(10).binary(BinaryOp::Lt, col(10))),
        ("eq_bpchar_col_col", col(11).binary(BinaryOp::Eq, col(11))),
        ("lt_bytea_col_col", col(12).binary(BinaryOp::Lt, col(12))),
        ("float4_out", col(9).cast(SqlType::TEXT)),
        ("float8_out", col(2).cast(SqlType::TEXT)),
        ("uuid_out", col(10).cast(SqlType::TEXT)),
        ("bytea_out", col(12).cast(SqlType::TEXT)),
        ("oid_out", col(13).cast(SqlType::TEXT)),
        ("float4_in", col(14).cast(SqlType::FLOAT4)),
        ("float8_in", col(14).cast(SqlType::FLOAT8)),
        ("bytea_in", col(16).cast(SqlType::BYTEA)),
        ("bpchar_assign", col(15).assign_cast(SqlType::bpchar(40))),
        ("bpchar_to_text", col(11).cast(SqlType::TEXT)),
        ("uuid_in", col(15).cast(SqlType::UUID)),
        (
            "like_prefix",
            col(4).binary(BinaryOp::Like, Expr::lit(Datum::Text("a%".into()))),
        ),
    ];
    let mut g = c.benchmark_group("kernels");
    g.throughput(Throughput::Elements(b.len as u64));
    for (name, e) in &cases {
        let mut run = || {
            black_box(eval(e, &b, Sel::All(b.len), &env).unwrap());
        };
        // AND keeps its open rows and two arms' results; LIKE builds its
        // matcher once per batch; a cast to text has offsets and bytes, as
        // does a varchar result, kept or cut.
        let budget = match *name {
            "and_two_cmp" | "like_prefix" => 3,
            "cast_i32_to_text" | "date_out" | "timestamp_out" | "varchar_assign"
            | "varchar_cut" | "float4_out" | "float8_out" | "uuid_out" | "bytea_out"
            | "oid_out" | "bytea_in" | "bpchar_assign" | "bpchar_to_text" => 2,
            _ => ALLOCS_PER_BATCH,
        };
        allocations(name, budget, &mut run);
        g.bench_function(*name, |bn| bn.iter(&mut run));
    }
    let pred = &cases.iter().find(|(n, _)| *n == "and_two_cmp").unwrap().1;
    let mut out = Vec::with_capacity(BATCH_ROWS);
    let mut run = || {
        filter(pred, &b, Sel::All(b.len), &env, &mut out).unwrap();
        black_box(out.len());
    };
    allocations("filter_and", 3, &mut run);
    g.bench_function("filter_and", |bn| bn.iter(&mut run));
    g.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
