//! The oracle's tables and queries: hand-built plans over two seeded
//! tables with nulls, duplicates, negative zero, NaN and infinities.

use pscale_exec::expr::{AggExpr, AggFunc, BinaryOp, Expr, UnaryOp};
use pscale_exec::plan::{JoinKind, PhysicalPlan, SortKey, TableRef};
use pscale_exec::types::{Datum, Field, Numeric, SqlType};

/// One oracle query: its name, plan, and whether its order is fixed.
pub struct Query {
    pub name: &'static str,
    pub plan: PhysicalPlan,
    pub ordered: bool,
}

fn num(mantissa: i128, scale: u16) -> Datum {
    Datum::Numeric(Numeric { mantissa, scale })
}

fn text(s: &str) -> Datum {
    Datum::Text(s.into())
}

/// `t(id, k, b, f, n, s, flag)`: 30 rows.
pub fn t() -> (TableRef, Vec<Vec<Datum>>) {
    use Datum::{Bool, Float8 as F, Int4 as I, Int8 as L, Null};
    let mut rows = vec![
        vec![
            I(0),
            I(1),
            L(10),
            F(0.0),
            num(150, 2),
            text("a"),
            Bool(true),
        ],
        vec![
            I(1),
            I(1),
            L(20),
            F(-0.0),
            num(225, 2),
            text("B"),
            Bool(false),
        ],
        vec![I(2), I(2), Null, F(1.5), Null, text("ab"), Null],
        vec![
            I(3),
            Null,
            L(30),
            F(f64::NAN),
            num(-100, 2),
            text(""),
            Bool(true),
        ],
        vec![
            I(4),
            I(3),
            L(-5),
            F(f64::INFINITY),
            num(0, 0),
            text("a"),
            Bool(true),
        ],
        vec![
            I(5),
            I(3),
            L(9_000_000_000_000_000_000),
            F(-0.0),
            num(1, 3),
            text("b"),
            Bool(false),
        ],
        vec![
            I(6),
            Null,
            Null,
            F(f64::NEG_INFINITY),
            num(100_125, 3),
            Null,
            Bool(false),
        ],
        vec![I(7), I(2), L(7), F(2.5), num(3000, 3), text("b"), Null],
        vec![
            I(8),
            I(4),
            L(7),
            F(-1.25),
            num(-5, 1),
            text("A"),
            Bool(true),
        ],
        vec![
            I(9),
            I(1),
            L(9_000_000_000_000_000_000),
            Null,
            num(77, 1),
            text("a"),
            Bool(false),
        ],
    ];
    for id in 10..30 {
        rows.push(vec![
            I(id),
            if id % 6 == 0 { Null } else { I((id * 7) % 5) },
            L(i64::from(id) * 3 - 40),
            F(f64::from(id) / 4.0 - 3.0),
            num(i128::from(id) * 11, 2),
            text(&format!("s{}", id % 7)),
            if id % 4 == 0 { Null } else { Bool(id % 3 == 0) },
        ]);
    }
    let table = TableRef {
        alias: None,
        id: 1,
        name: "t".into(),
        columns: vec![
            Field::new("id", SqlType::INT4, false),
            Field::new("k", SqlType::INT4, true),
            Field::new("b", SqlType::INT8, true),
            Field::new("f", SqlType::FLOAT8, true),
            Field::new("n", SqlType::NUMERIC, true),
            Field::new("s", SqlType::TEXT, true),
            Field::new("flag", SqlType::BOOL, true),
        ],
        primary_key: vec![],
        short: None,
        scan: 0,
        heap: 0,
    };
    (table, rows)
}

/// `u(uk, v)`: 10 rows, null and duplicate keys.
pub fn u() -> (TableRef, Vec<Vec<Datum>>) {
    use Datum::{Int4 as I, Null};
    let rows = vec![
        vec![I(1), text("x")],
        vec![I(1), text("y")],
        vec![I(2), text("z")],
        vec![Null, text("n")],
        vec![I(5), text("w")],
        vec![I(3), Null],
        vec![Null, Null],
        vec![I(4), text("q")],
        vec![I(4), text("q")],
        vec![I(9), text("none")],
    ];
    let table = TableRef {
        alias: None,
        id: 2,
        name: "u".into(),
        columns: vec![
            Field::new("uk", SqlType::INT4, true),
            Field::new("v", SqlType::TEXT, true),
        ],
        primary_key: vec![],
        short: None,
        scan: 0,
        heap: 0,
    };
    (table, rows)
}

// t's columns.
pub const ID: usize = 0;
pub const K: usize = 1;
pub const B: usize = 2;
pub const F: usize = 3;
pub const N: usize = 4;
pub const S: usize = 5;
pub const FLAG: usize = 6;

pub fn c(i: usize) -> Expr {
    Expr::col(i)
}

pub fn i4(v: i32) -> Expr {
    Expr::lit(Datum::Int4(v))
}

pub fn i8(v: i64) -> Expr {
    Expr::lit(Datum::Int8(v))
}

pub fn f8(v: f64) -> Expr {
    Expr::lit(Datum::Float8(v))
}

pub fn txt(s: &str) -> Expr {
    Expr::lit(text(s))
}

pub fn op(l: Expr, o: BinaryOp, r: Expr) -> Expr {
    l.binary(o, r)
}

pub fn is_null(e: Expr) -> Expr {
    e.unary(UnaryOp::IsNull)
}

/// A scan of `t` (or `u`) reading `cols`, optionally filtered.
pub fn scan(u_table: bool, cols: &[usize], filter: Option<Expr>) -> Box<PhysicalPlan> {
    let table = if u_table { u().0 } else { t().0 };
    Box::new(PhysicalPlan::SeqScan {
        table,
        projection: cols.to_vec(),
        filter,
    })
}

/// All of `t`.
pub fn all_t() -> Box<PhysicalPlan> {
    scan(false, &[0, 1, 2, 3, 4, 5, 6], None)
}

pub fn filter(input: Box<PhysicalPlan>, predicate: Expr) -> Box<PhysicalPlan> {
    Box::new(PhysicalPlan::Filter { input, predicate })
}

pub fn project(input: Box<PhysicalPlan>, exprs: Vec<Expr>) -> Box<PhysicalPlan> {
    Box::new(PhysicalPlan::Project {
        input,
        exprs: exprs.into_iter().map(|e| (e, "x".into())).collect(),
    })
}

pub fn a(func: AggFunc, arg: Option<Expr>) -> AggExpr {
    AggExpr::new(func, arg)
}

pub fn distinct(mut x: AggExpr) -> AggExpr {
    x.distinct = true;
    x
}

pub fn filtered(mut x: AggExpr, f: Expr) -> AggExpr {
    x.filter = Some(f);
    x
}

pub fn group(input: Box<PhysicalPlan>, keys: Vec<Expr>, aggs: Vec<AggExpr>) -> Box<PhysicalPlan> {
    Box::new(PhysicalPlan::HashAggregate {
        input,
        group_by: keys.into_iter().map(|e| (e, "g".into())).collect(),
        aggs: aggs.into_iter().map(|x| (x, "a".into())).collect(),
    })
}

/// A sort key: `(expr, descending, nulls first)`.
pub fn key(e: Expr, descending: bool, nulls_first: bool) -> SortKey {
    SortKey {
        expr: e,
        descending,
        nulls_first,
    }
}

pub fn sort(input: Box<PhysicalPlan>, keys: Vec<SortKey>) -> Box<PhysicalPlan> {
    Box::new(PhysicalPlan::Sort { input, keys })
}

pub fn limit(input: Box<PhysicalPlan>, l: Option<i64>, o: Option<i64>) -> Box<PhysicalPlan> {
    Box::new(PhysicalPlan::Limit {
        input,
        limit: l.map(i8),
        offset: o.map(i8),
    })
}

pub fn hash_join(
    left: Box<PhysicalPlan>,
    right: Box<PhysicalPlan>,
    kind: JoinKind,
    keys: Vec<(Expr, Expr)>,
    residual: Option<Expr>,
) -> Box<PhysicalPlan> {
    Box::new(PhysicalPlan::HashJoin {
        left,
        right,
        kind,
        keys,
        residual,
    })
}

pub fn nl_join(
    left: Box<PhysicalPlan>,
    right: Box<PhysicalPlan>,
    kind: JoinKind,
    predicate: Option<Expr>,
) -> Box<PhysicalPlan> {
    Box::new(PhysicalPlan::NestedLoopJoin {
        left,
        right,
        kind,
        predicate,
    })
}
