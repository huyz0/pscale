//! An inner or semi join's conjuncts over no column gate it, as Postgres's
//! gating `Result` does: tested once, before either side is read.

use super::ops::table;
use crate::error::{Result, SqlState};
use crate::expr::{BinaryOp, Expr};
use crate::memory::MemoryBudget;
use crate::ops::{Context, collect};
use crate::plan::{JoinKind, PhysicalPlan, TableRef};
use crate::scalar::eval::Env;
use crate::testgen::source::MemSource;
use crate::types::{Datum, Field, SqlType};

fn side(id: u64) -> TableRef {
    let mut t = table(vec![Field::new("a", SqlType::INT8, false)]);
    t.id = id;
    t
}

fn scan(t: &TableRef) -> PhysicalPlan {
    PhysicalPlan::SeqScan {
        table: t.clone(),
        projection: vec![0],
        filter: None,
    }
}

/// `1 / (a - a)`: raises on every row.
fn raising(col: usize) -> Expr {
    Expr::lit(Datum::Int8(1)).binary(
        BinaryOp::Div,
        Expr::col(col).binary(BinaryOp::Sub, Expr::col(col)),
    )
}

fn run(src: &MemSource, plan: &PhysicalPlan) -> Result<Vec<Vec<Datum>>> {
    let cx = Context {
        env: Env::default(),
        source: src,
        interrupt: None,
    };
    let budget = MemoryBudget::new(1 << 20);
    crate::ops::build(plan, &budget).and_then(|mut op| collect(op.as_mut(), &cx))
}

#[test]
fn a_constant_join_condition_gates_inner_and_semi_joins_only() {
    let (l, r) = (side(1), side(2));
    let rows: Vec<Vec<Datum>> = (0..5).map(|i| vec![Datum::Int8(i)]).collect();
    let mut src = MemSource::new();
    src.insert(&l, &rows).unwrap();
    src.insert(&r, &rows).unwrap();
    let kinds = [
        JoinKind::Inner,
        JoinKind::Semi,
        JoinKind::Left,
        JoinKind::Anti,
    ];
    for gate in [Expr::lit(Datum::Bool(false)), Expr::null(SqlType::BOOL)] {
        for kind in kinds {
            let cond = Some(Expr::And(vec![gate.clone(), Expr::lit(Datum::Bool(true))]));
            let hash = PhysicalPlan::HashJoin {
                left: Box::new(scan(&l)),
                right: Box::new(scan(&r)),
                kind,
                keys: vec![(raising(0), Expr::col(0))],
                residual: cond.clone(),
            };
            let nested = PhysicalPlan::NestedLoopJoin {
                left: Box::new(scan(&l)),
                right: Box::new(scan(&r)),
                kind,
                predicate: Some(Expr::And(vec![
                    gate.clone(),
                    raising(0).binary(BinaryOp::Eq, Expr::col(1)),
                ])),
            };
            let gated = matches!(kind, JoinKind::Inner | JoinKind::Semi);
            // Keys are evaluated per left row: ungated, they raise.
            let got = run(&src, &hash);
            if gated {
                assert_eq!(got.unwrap(), Vec::<Vec<Datum>>::new(), "{kind:?}");
            } else {
                assert_eq!(got.unwrap_err().state, SqlState::DivisionByZero, "{kind:?}");
            }
            // The nested loop's predicate stops at its first conjunct.
            let got = run(&src, &nested).unwrap();
            let want = match kind {
                JoinKind::Left => rows
                    .iter()
                    .map(|r| vec![r[0].clone(), Datum::Null])
                    .collect(),
                JoinKind::Anti => rows.clone(),
                _ => Vec::new(),
            };
            assert_eq!(got, want, "{kind:?}");
        }
    }
    // A raising gate raises before either side is read, even over none.
    let mut empty = MemSource::new();
    empty.insert(&l, &[]).unwrap();
    empty.insert(&r, &[]).unwrap();
    let plan = PhysicalPlan::NestedLoopJoin {
        left: Box::new(scan(&l)),
        right: Box::new(scan(&r)),
        kind: JoinKind::Inner,
        predicate: Some(
            Expr::lit(Datum::Int8(1))
                .binary(BinaryOp::Div, Expr::lit(Datum::Int8(0)))
                .binary(BinaryOp::Eq, Expr::lit(Datum::Int8(1))),
        ),
    };
    assert_eq!(
        run(&empty, &plan).unwrap_err().state,
        SqlState::DivisionByZero
    );
}
