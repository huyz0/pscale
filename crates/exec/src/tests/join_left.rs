//! How much of its left side a join reads, told by the rows that raise.

use super::ops::table;
use crate::expr::{BinaryOp, Expr};
use crate::memory::MemoryBudget;
use crate::ops::{Context, collect};
use crate::plan::{JoinKind, PhysicalPlan, TableRef};
use crate::scalar::eval::Env;
use crate::testgen::source::MemSource;
use crate::types::{Datum, Field, SqlType};

/// A nested loop reads its whole left side even when the right is empty,
/// as `ExecNestLoop` does: a left row past the first batch that raises
/// (`1 / (a - 2500)`) raises, where a hash join stops after the first.
#[test]
fn a_nested_loop_reads_its_left_side_whole() {
    let mut l = table(vec![Field::new("a", SqlType::INT8, false)]);
    l.id = 1;
    let mut e = table(vec![Field::new("b", SqlType::INT8, true)]);
    e.id = 2;
    let mut src = MemSource::new();
    let rows: Vec<Vec<Datum>> = (0..3_000).map(|i| vec![Datum::Int8(i)]).collect();
    src.insert(&l, &rows).unwrap();
    src.insert(&e, &[]).unwrap();
    let left = || {
        Box::new(PhysicalPlan::Project {
            input: Box::new(PhysicalPlan::SeqScan {
                table: l.clone(),
                projection: vec![0],
                filter: None,
            }),
            exprs: vec![(
                Expr::lit(Datum::Int8(1)).binary(
                    BinaryOp::Div,
                    Expr::col(0).binary(BinaryOp::Sub, Expr::lit(Datum::Int8(2_500))),
                ),
                "x".into(),
            )],
        })
    };
    let right = || {
        Box::new(PhysicalPlan::SeqScan {
            table: e.clone(),
            projection: vec![0],
            filter: None,
        })
    };
    let budget = MemoryBudget::new(1 << 20);
    let cx = Context {
        env: Env::default(),
        source: &src,
        interrupt: None,
    };
    let go = |p: &PhysicalPlan| {
        crate::ops::build(p, &budget).and_then(|mut op| collect(op.as_mut(), &cx))
    };
    for kind in [JoinKind::Inner, JoinKind::Semi] {
        let nested = PhysicalPlan::NestedLoopJoin {
            left: left(),
            right: right(),
            kind,
            predicate: Some(Expr::col(1).binary(BinaryOp::Gt, Expr::col(0))),
        };
        assert_eq!(
            go(&nested).unwrap_err().state,
            crate::error::SqlState::DivisionByZero
        );
        let hash = PhysicalPlan::HashJoin {
            left: left(),
            right: right(),
            kind,
            keys: vec![(Expr::col(0), Expr::col(0))],
            residual: None,
        };
        assert_eq!(go(&hash).unwrap(), Vec::<Vec<Datum>>::new());
    }
}

/// Under `LIMIT 1`, a left row that raises after the first is never
/// reached, as in Postgres 17 over `a(x, z) = {(1,1), (2,0), (3,1)}`,
/// `b(y) = {1, 2, 3}`: `EXISTS (.. b.y = a.x AND b.y / a.z > 0)`, `NOT
/// EXISTS (.. AND b.y / a.z > 5)` and `JOIN b ON b.y = a.x / a.z` each
/// return the first row; without the limit each raises `22012`.
#[test]
fn a_failing_left_row_waits_for_the_rows_before_it() {
    let mut a = table(vec![
        Field::new("x", SqlType::INT8, true),
        Field::new("z", SqlType::INT8, true),
    ]);
    a.id = 1;
    let mut b = table(vec![Field::new("y", SqlType::INT8, true)]);
    b.id = 2;
    let i = |v: i64| Datum::Int8(v);
    let mut src = MemSource::new();
    src.insert(&a, &[vec![i(1), i(1)], vec![i(2), i(0)], vec![i(3), i(1)]])
        .unwrap();
    src.insert(&b, &[vec![i(1)], vec![i(2)], vec![i(3)]])
        .unwrap();
    let scan_of = |t: &TableRef| {
        Box::new(PhysicalPlan::SeqScan {
            table: t.clone(),
            projection: (0..t.columns.len()).collect(),
            filter: None,
        })
    };
    let lit = |v| Expr::lit(Datum::Int8(v));
    let y_over_z = || Expr::col(2).binary(BinaryOp::Div, Expr::col(1));
    let cases = [
        (
            JoinKind::Semi,
            vec![(Expr::col(0), Expr::col(0))],
            Some(y_over_z().binary(BinaryOp::Gt, lit(0))),
            vec![i(1), i(1)],
        ),
        (
            JoinKind::Anti,
            vec![(Expr::col(0), Expr::col(0))],
            Some(y_over_z().binary(BinaryOp::Gt, lit(5))),
            vec![i(1), i(1)],
        ),
        (
            JoinKind::Inner,
            vec![(
                Expr::col(0).binary(BinaryOp::Div, Expr::col(1)),
                Expr::col(0),
            )],
            None,
            vec![i(1), i(1), i(1)],
        ),
    ];
    let budget = MemoryBudget::new(1 << 20);
    let cx = Context {
        env: Env::default(),
        source: &src,
        interrupt: None,
    };
    for (kind, keys, residual, first) in cases {
        let join = PhysicalPlan::HashJoin {
            left: scan_of(&a),
            right: scan_of(&b),
            kind,
            keys,
            residual,
        };
        let limited = PhysicalPlan::Limit {
            input: Box::new(join.clone()),
            limit: Some(lit(1)),
            offset: None,
        };
        let go = |p: &PhysicalPlan| {
            crate::ops::build(p, &budget).and_then(|mut op| collect(op.as_mut(), &cx))
        };
        assert_eq!(go(&limited).unwrap(), vec![first], "{kind:?}");
        assert_eq!(
            go(&join).unwrap_err().state,
            crate::error::SqlState::DivisionByZero,
            "{kind:?}"
        );
    }
}
