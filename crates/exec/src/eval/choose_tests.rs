//! `CASE`, `COALESCE`, `NULLIF`, `GREATEST` and `LEAST` by the batch against
//! the row evaluator: every type, over all rows and some, and errors in arms
//! that no row takes.

use super::eval;
use crate::batch::{Batch, Column, Sel};
use crate::error::SqlState;
use crate::expr::{BinaryOp, Expr};
use crate::memory::MemoryBudget;
use crate::scalar::eval::{Env, eval_row};
use crate::testgen::{Rng, value};
use crate::types::{Datum, SqlType, TypeKind};

const N: usize = 97;

/// Two columns of `ty` with nulls and equal values, one without nulls, and
/// a small number.
fn batch(rng: &mut Rng, ty: SqlType) -> Batch {
    let few: Vec<Datum> = (0..6).map(|_| value(rng, ty.kind)).collect();
    let mut cols = Vec::new();
    for nulls in [3, 5, 0] {
        let cells = (0..N).map(|_| match nulls {
            0 => rng.pick(&few),
            n if rng.chance(n) => Datum::Null,
            _ => rng.pick(&few),
        });
        let cells: Vec<Datum> = cells.collect();
        cols.push(Column::from_datums(ty, &cells).unwrap());
    }
    let small: Vec<Datum> = (0..N).map(|i| Datum::Int4(i as i32 % 5)).collect();
    cols.push(Column::from_datums(SqlType::INT4, &small).unwrap());
    Batch::new(cols, N)
}

fn check(e: &Expr, b: &Batch, sel: Sel<'_>) {
    let env = Env::default();
    let col = eval(e, b, sel, &env).and_then(|v| v.into_column(N, sel, &env));
    let mut rows = Vec::new();
    sel.for_each(|i| rows.push(i));
    let want: Result<Vec<Datum>, _> = rows.iter().map(|&i| eval_row(e, &b.row(i), &env)).collect();
    match (col, want) {
        (Ok(c), Ok(want)) => {
            for (i, w) in rows.iter().zip(want) {
                let got = c.datum(*i);
                assert_eq!(format!("{got:?}"), format!("{w:?}"), "row {i} of {e:?}");
            }
        }
        (Err(a), Err(b)) => assert_eq!(a.state, b.state, "{e:?}"),
        (a, b) => panic!("{e:?}: {a:?} and {b:?}"),
    }
}

#[test]
fn choices_equal_the_row_evaluator() {
    let types = [
        SqlType::BOOL,
        SqlType::INT2,
        SqlType::INT4,
        SqlType::INT8,
        SqlType::FLOAT8,
        SqlType::NUMERIC,
        SqlType::TEXT,
        SqlType::of(TypeKind::Date),
        SqlType::of(TypeKind::Timestamp),
    ];
    let mut rng = Rng::new(7);
    let col = Expr::col;
    let small = |n| col(3).binary(BinaryOp::Lt, Expr::lit(Datum::Int4(n)));
    for ty in types {
        let b = batch(&mut rng, ty);
        let c = Expr::Literal {
            value: value(&mut rng, ty.kind),
            ty,
        };
        let null = Expr::null(ty);
        let case = |whens: Vec<(Expr, Expr)>, otherwise: Option<Expr>| Expr::Case {
            operand: None,
            whens,
            otherwise: otherwise.map(Box::new),
        };
        let mut all = vec![
            case(vec![(small(2), col(0))], None),
            case(
                vec![(small(2), col(0)), (small(4), c.clone())],
                Some(col(1)),
            ),
            case(vec![(small(0), col(0)), (small(9), col(2))], Some(col(1))),
            case(vec![(small(2), null.clone())], Some(c.clone())),
            case(vec![(small(2), null.clone())], Some(null.clone())),
            case(vec![(Expr::lit(Datum::Bool(true)), col(0))], None),
            case(vec![(Expr::null(SqlType::BOOL), col(0))], Some(col(2))),
            Expr::Case {
                operand: Some(Box::new(col(0))),
                whens: vec![(col(1), col(2)), (c.clone(), null.clone())],
                otherwise: Some(Box::new(col(0))),
            },
            Expr::Case {
                operand: Some(Box::new(c.clone())),
                whens: vec![(col(1), c.clone()), (c.clone(), col(1))],
                otherwise: None,
            },
        ];
        let lists = [
            vec![col(0)],
            vec![col(0), col(1)],
            vec![col(0), col(1), col(2)],
            vec![col(2), col(0)],
            vec![col(2), col(2), c.clone()],
            vec![c.clone(), col(2)],
            vec![col(0), null.clone(), c.clone()],
            vec![null.clone(), null.clone()],
            vec![null.clone(), col(1)],
            vec![c.clone(), c.clone(), null.clone()],
        ];
        for args in lists {
            all.push(Expr::Coalesce(args.clone()));
            for greatest in [true, false] {
                let args = args.clone();
                all.push(Expr::Extreme { greatest, args });
            }
            if let [left, right] = &args[..] {
                let (left, right) = (Box::new(left.clone()), Box::new(right.clone()));
                all.push(Expr::NullIf { left, right });
            }
        }
        for e in &all {
            check(e, &b, Sel::All(N));
            for step in [1, 2, 5, 40, 200] {
                let rows: Vec<u32> = (step - 1..N as u32).step_by(step as usize).collect();
                check(e, &b, Sel::Some(&rows));
            }
        }
    }
}

/// An arm raises for the rows that take it only, and a condition for those
/// that come to it.
#[test]
fn arms_that_no_row_takes_raise_nothing() {
    let b = batch(&mut Rng::new(1), SqlType::INT4);
    let is = |n| Expr::col(3).binary(BinaryOp::Eq, Expr::lit(Datum::Int4(n)));
    let inverse = Expr::lit(Datum::Int4(12)).binary(BinaryOp::Div, Expr::col(3));
    let raise = Expr::lit(Datum::Int4(1)).binary(BinaryOp::Div, Expr::lit(Datum::Int4(0)));
    let case = |whens, otherwise: &Expr| Expr::Case {
        operand: None,
        whens,
        otherwise: Some(Box::new(otherwise.clone())),
    };
    let positive = inverse
        .clone()
        .binary(BinaryOp::Gt, Expr::lit(Datum::Int4(4)));
    let fine = [
        case(vec![(is(0), Expr::col(3))], &inverse),
        case(
            vec![
                (is(0), Expr::col(3)),
                (positive.clone(), is(1).cast(SqlType::INT4)),
            ],
            &inverse,
        ),
        case(vec![(is(7), raise.clone())], &Expr::col(3)),
        Expr::Coalesce(vec![Expr::col(2), raise.clone()]),
    ];
    let env = Env::default();
    for e in &fine {
        assert!(eval(e, &b, Sel::All(N), &env).is_ok(), "{e:?}");
        check(e, &b, Sel::All(N));
    }
    let args = vec![Expr::col(2), raise.clone()];
    let greatest = true;
    for e in [
        case(vec![(positive, Expr::col(3))], &Expr::col(3)),
        case(vec![(is(1), Expr::col(3))], &inverse),
        Expr::Coalesce(vec![Expr::col(0), raise]),
        Expr::Extreme { greatest, args },
    ] {
        let err = eval(&e, &b, Sel::All(N), &env).unwrap_err();
        assert_eq!(err.state, SqlState::DivisionByZero, "{e:?}");
    }
}

/// Chosen strings count against the budget while they live.
#[test]
fn chosen_strings_are_counted_against_the_budget() {
    let long = "x".repeat(8 << 10);
    let cells = |s: &str| Column::from_datums(SqlType::TEXT, &vec![Datum::Text(s.into()); N]);
    let b = Batch::new(
        vec![
            cells(&long).unwrap(),
            cells("y").unwrap(),
            Column::from_datums(
                SqlType::BOOL,
                &(0..N).map(|i| Datum::Bool(i > 0)).collect::<Vec<_>>(),
            )
            .unwrap(),
        ],
        N,
    );
    let e = Expr::Case {
        operand: None,
        whens: vec![(Expr::col(2), Expr::col(0))],
        otherwise: Some(Box::new(Expr::col(1))),
    };
    let need = (N - 1) * long.len() + 1;
    for (budget, ok) in [(need, true), (need - 1, false)] {
        let budget = MemoryBudget::new(budget);
        let env = Env {
            budget: Some(&budget),
            ..Env::default()
        };
        let v = eval(&e, &b, Sel::All(N), &env);
        assert_eq!(v.is_ok(), ok);
        assert_eq!(budget.used(), if ok { need } else { 0 });
        drop(v);
        assert_eq!(budget.used(), 0);
    }
}
