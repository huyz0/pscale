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

/// The rows a semi or anti join decides before a residual raises are
/// handed out first, as Postgres sends them before the error: left rows
/// 0 to 9, the residual raising at 5.
#[test]
fn rows_decided_before_a_residual_raises_come_out_first() {
    let (l, r) = (side(1), side(2));
    let rows: Vec<Vec<Datum>> = (0..10).map(|i| vec![Datum::Int8(i)]).collect();
    let mut src = MemSource::new();
    src.insert(&l, &rows).unwrap();
    src.insert(&r, &rows).unwrap();
    // 1 / (a - 5): raises at 5, negative or 0 below it, positive above.
    let inv = || {
        Expr::lit(Datum::Int8(1)).binary(
            BinaryOp::Div,
            Expr::col(0).binary(BinaryOp::Sub, Expr::lit(Datum::Int8(5))),
        )
    };
    let below: Vec<Vec<Datum>> = rows[..5].to_vec();
    let cases = [
        (
            JoinKind::Semi,
            inv().binary(BinaryOp::Eq, inv()),
            below.clone(),
        ),
        (
            JoinKind::Anti,
            inv().binary(BinaryOp::Gt, Expr::lit(Datum::Int8(0))),
            below,
        ),
        (JoinKind::Anti, inv().binary(BinaryOp::Eq, inv()), vec![]),
    ];
    for (kind, residual, want) in cases {
        let plan = PhysicalPlan::HashJoin {
            left: Box::new(scan(&l)),
            right: Box::new(scan(&r)),
            kind,
            keys: vec![(Expr::col(0), Expr::col(0))],
            residual: Some(residual),
        };
        let cx = Context {
            env: Env::default(),
            source: &src,
            interrupt: None,
        };
        let budget = MemoryBudget::new(1 << 20);
        let mut op = crate::ops::build(&plan, &budget).unwrap();
        let mut out = crate::batch::Batch::empty();
        let mut got = Vec::new();
        let err = loop {
            match op.next(&cx, &mut out) {
                Ok(true) => out.live().for_each(|i| got.push(out.row(i))),
                Ok(false) => panic!("{kind:?}: no error"),
                Err(e) => break e,
            }
        };
        assert_eq!(err.state, SqlState::DivisionByZero);
        assert_eq!(got, want, "{kind:?}");
    }
    // 300 right rows per key, more than one round of tries takes: the
    // rows after the failing one are never tried again, so their own
    // error (22003 from a * 2e18, at 6 and up) never replaces it.
    let mut twice = MemSource::new();
    twice.insert(&l, &rows).unwrap();
    twice.insert(&r, &vec![rows.clone(); 300].concat()).unwrap();
    let big = Expr::col(0)
        .binary(
            BinaryOp::Mul,
            Expr::lit(Datum::Int8(2_000_000_000_000_000_000)),
        )
        .binary(BinaryOp::Gt, Expr::lit(Datum::Int8(0)));
    let plan = PhysicalPlan::HashJoin {
        left: Box::new(scan(&l)),
        right: Box::new(scan(&r)),
        kind: JoinKind::Semi,
        keys: vec![(Expr::col(0), Expr::col(0))],
        residual: Some(Expr::And(vec![inv().binary(BinaryOp::Eq, inv()), big])),
    };
    let err = run(&twice, &plan).unwrap_err();
    assert_eq!(err.state, SqlState::DivisionByZero, "{}", err.message);
}
