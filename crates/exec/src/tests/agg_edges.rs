//! Aggregate answers at the edges, recorded from Postgres 17.12: ties in
//! `min` and `max`, overflow checks, infinities, `NaN`, wide integer sums.

use super::agg::agg_plan;
use super::ops::{run, table};
use crate::error::SqlState;
use crate::expr::{AggExpr, AggFunc, Expr};
use crate::memory::MemoryBudget;
use crate::scalar::ops;
use crate::testgen::source::MemSource;
use crate::types::{Datum, Field, Numeric, SqlType};

/// Postgres 17.12: `max(x), min(x)` over `(1.0), (1.00)` is `1.00|1.00`,
/// over `(0), (-0)` floats `-0|-0`: `numeric_larger`, `float8larger` and
/// the rest keep the newer of two equal values.
#[test]
fn min_and_max_keep_the_newer_of_equal_values() {
    let schema = vec![
        Field::new("f", SqlType::FLOAT8, true),
        Field::new("n", SqlType::NUMERIC, true),
    ];
    let t = table(schema);
    let num = |m, s| {
        Datum::Numeric(Numeric {
            mantissa: m,
            scale: s,
        })
    };
    let rows = vec![
        vec![Datum::Float8(0.0), num(10, 1)],
        vec![Datum::Float8(-0.0), num(100, 2)],
    ];
    let mut src = MemSource::new();
    src.insert(&t, &rows).unwrap();
    let aggs: Vec<AggExpr> = [AggFunc::Max, AggFunc::Min]
        .into_iter()
        .flat_map(|f| {
            [
                AggExpr::new(f, Some(Expr::col(0))),
                AggExpr::new(f, Some(Expr::col(1))),
            ]
        })
        .collect();
    let budget = MemoryBudget::new(1 << 20);
    let got = run(&agg_plan(&t, &[], &aggs), &src, &budget).unwrap();
    let neg0 = |d: &Datum| matches!(d, Datum::Float8(x) if x.to_bits() == (-0.0f64).to_bits());
    assert!(neg0(&got[0][0]) && neg0(&got[0][2]), "{got:?}");
    assert_eq!(got[0][1], num(100, 2));
    assert_eq!(got[0][3], num(100, 2));
}

/// Edge answers recorded from Postgres 17.12 (`SELECT agg(x) FROM
/// (VALUES ..) v(x)`): `float8pl` and `float8_accum` overflow checks,
/// infinities, `NaN`, and the integer sums past their input type.
#[test]
fn aggregate_edges_follow_postgres() {
    let one =
        |ty: SqlType, vals: Vec<Datum>, f: AggFunc| -> std::result::Result<String, SqlState> {
            let t = table(vec![Field::new("x", ty, true)]);
            let mut src = MemSource::new();
            let rows: Vec<Vec<Datum>> = vals.into_iter().map(|d| vec![d]).collect();
            src.insert(&t, &rows).unwrap();
            let plan = agg_plan(&t, &[], &[AggExpr::new(f, Some(Expr::col(0)))]);
            let budget = MemoryBudget::new(1 << 20);
            let r = run(&plan, &src, &budget).map_err(|e| e.state)?;
            let mut s = String::new();
            ops::to_text(&r[0][0], Default::default(), &mut s);
            Ok(s)
        };
    let f = |v: &[f64]| v.iter().map(|&x| Datum::Float8(x)).collect::<Vec<_>>();
    let overflow = Err(SqlState::NumericValueOutOfRange);
    assert_eq!(
        one(SqlType::FLOAT8, f(&[1e308, 1e308]), AggFunc::Sum),
        overflow
    );
    assert_eq!(
        one(SqlType::FLOAT8, f(&[1e300, -1e300, 5.0]), AggFunc::Avg),
        overflow
    );
    assert_eq!(
        one(SqlType::FLOAT8, f(&[1e200, 1e200]), AggFunc::Avg).unwrap(),
        "1e+200"
    );
    // `Sxx` passes the largest double only on the fourth value, though
    // no single input's square does.
    let a = 1.3e154;
    assert_eq!(
        one(SqlType::FLOAT8, f(&[0.0, a, 0.0]), AggFunc::Avg).unwrap(),
        "4.333333333333333e+153"
    );
    assert_eq!(
        one(SqlType::FLOAT8, f(&[0.0, a, 0.0, a]), AggFunc::Avg),
        overflow
    );
    assert_eq!(
        one(SqlType::FLOAT8, f(&[1e154, 0.0, 1e154, 0.0]), AggFunc::Avg),
        overflow
    );
    let (b, c) = (1.2e153, 5e153);
    assert_eq!(
        one(SqlType::FLOAT8, f(&[0.0, b, 0.0, b, 0.0]), AggFunc::Avg).unwrap(),
        "4.8e+152"
    );
    assert_eq!(
        one(SqlType::FLOAT8, f(&[0.0, c, 0.0, c, 0.0]), AggFunc::Avg).unwrap(),
        "2e+153"
    );
    assert_eq!(
        one(SqlType::FLOAT8, f(&[0.0, 0.0, 0.0, c]), AggFunc::Avg),
        overflow
    );
    assert_eq!(
        one(SqlType::FLOAT8, f(&[f64::INFINITY, 1.0]), AggFunc::Avg).unwrap(),
        "Infinity"
    );
    assert_eq!(
        one(
            SqlType::FLOAT8,
            f(&[f64::INFINITY, f64::NEG_INFINITY]),
            AggFunc::Sum
        )
        .unwrap(),
        "NaN"
    );
    let n = |v: &[Numeric]| v.iter().map(|&x| Datum::Numeric(x)).collect::<Vec<_>>();
    let infs = n(&[Numeric::INFINITY, Numeric::NEG_INFINITY]);
    assert_eq!(
        one(SqlType::NUMERIC, infs.clone(), AggFunc::Avg).unwrap(),
        "NaN"
    );
    assert_eq!(one(SqlType::NUMERIC, infs, AggFunc::Sum).unwrap(), "NaN");
    let nan = n(&[Numeric::NAN, Numeric::from_i64(1)]);
    assert_eq!(
        one(SqlType::NUMERIC, nan.clone(), AggFunc::Avg).unwrap(),
        "NaN"
    );
    assert_eq!(one(SqlType::NUMERIC, nan, AggFunc::Sum).unwrap(), "NaN");
    let big = vec![Datum::Int8(i64::MAX), Datum::Int8(i64::MAX)];
    assert_eq!(
        one(SqlType::INT8, big.clone(), AggFunc::Sum).unwrap(),
        "18446744073709551614"
    );
    assert_eq!(
        one(SqlType::INT8, big, AggFunc::Avg).unwrap(),
        "9223372036854775807"
    );
    let ints = vec![Datum::Int4(i32::MAX), Datum::Int4(i32::MAX)];
    assert_eq!(
        one(SqlType::INT4, ints, AggFunc::Sum).unwrap(),
        "4294967294"
    );
    let small = vec![Datum::Int4(1), Datum::Int4(2), Datum::Int4(2)];
    assert_eq!(
        one(SqlType::INT4, small, AggFunc::Avg).unwrap(),
        "1.6666666666666667"
    );
}

/// Postgres 17.12: `SELECT sum(1 / x) FILTER (WHERE x <> 0) FROM (VALUES
/// (0), (1), (2)) t(x)` is `1`: the argument is evaluated only on rows
/// that pass the filter.
#[test]
fn filter_comes_before_the_argument() {
    use crate::expr::BinaryOp;
    let t = table(vec![Field::new("x", SqlType::INT4, true)]);
    let mut src = MemSource::new();
    let rows: Vec<Vec<Datum>> = (0..3).map(|i| vec![Datum::Int4(i)]).collect();
    src.insert(&t, &rows).unwrap();
    let mut a = AggExpr::new(
        AggFunc::Sum,
        Some(Expr::lit(Datum::Int4(1)).binary(BinaryOp::Div, Expr::col(0))),
    );
    a.filter = Some(Expr::col(0).binary(BinaryOp::Ne, Expr::lit(Datum::Int4(0))));
    let budget = MemoryBudget::new(1 << 20);
    let got = run(&agg_plan(&t, &[], &[a]), &src, &budget).unwrap();
    assert_eq!(got, vec![vec![Datum::Int8(1)]]);
}

/// `FILTER` is a boolean expression, not a qual: over `q(a, b) = {(null,
/// 0)}`, Postgres 17 runs `count(*) FILTER (WHERE a > 1 AND 1 / b > 0)` to
/// `22012`, while `WHERE a > 1 AND 1 / b > 0` stops at the null arm.
#[test]
fn an_aggregate_filter_runs_every_and_arm() {
    use crate::expr::BinaryOp;
    let t = table(vec![
        Field::new("a", SqlType::INT4, true),
        Field::new("b", SqlType::INT4, true),
    ]);
    let mut src = MemSource::new();
    src.insert(&t, &[vec![Datum::Null, Datum::Int4(0)]])
        .unwrap();
    let int = |v| Expr::lit(Datum::Int4(v));
    let p = Expr::And(vec![
        Expr::col(0).binary(BinaryOp::Gt, int(1)),
        int(1)
            .binary(BinaryOp::Div, Expr::col(1))
            .binary(BinaryOp::Gt, int(0)),
    ]);
    let mut a = AggExpr::new(AggFunc::CountStar, None);
    a.filter = Some(p.clone());
    let budget = MemoryBudget::new(1 << 20);
    let err = run(&agg_plan(&t, &[], &[a]), &src, &budget).unwrap_err();
    assert_eq!(err.state, crate::error::SqlState::DivisionByZero);
    let filtered = crate::plan::PhysicalPlan::Filter {
        input: Box::new(crate::plan::PhysicalPlan::SeqScan {
            table: t.clone(),
            projection: vec![0, 1],
            filter: None,
        }),
        predicate: p,
    };
    assert_eq!(
        run(&filtered, &src, &budget).unwrap(),
        Vec::<Vec<Datum>>::new()
    );
}

/// `sum(real)` is `real` and `avg(real)` `double precision` on Postgres 17
/// (`float4pl`, `float4_accum`), though `real` is not executed yet.
#[test]
fn real_sums_stay_real_and_average_as_double() {
    use crate::types::TypeKind;
    let input = [Field::new("r", SqlType::of(TypeKind::Float4), true)];
    let ty = |f| AggExpr::new(f, Some(Expr::col(0))).ty(&input).unwrap();
    assert_eq!(ty(AggFunc::Sum), SqlType::of(TypeKind::Float4));
    assert_eq!(ty(AggFunc::Avg), SqlType::FLOAT8);
}
