//! Casts to and from `char(n)` against the row evaluator, and the memory
//! a large column holds.

use super::eval;
use super::room::FREE;
use super::tests::compare_one;
use crate::batch::{Batch, Column, Sel};
use crate::error::SqlState;
use crate::expr::Expr;
use crate::memory::MemoryBudget;
use crate::scalar::eval::Env;
use crate::types::{Datum, SqlType, TypeKind};

fn strings(ty: SqlType, texts: &[Option<&str>]) -> Batch {
    let d: Vec<Datum> = texts
        .iter()
        .map(|t| match t {
            None => Datum::Null,
            Some(t) if ty == SqlType::TEXT => Datum::Text((*t).into()),
            Some(t) => Datum::Bpchar((*t).into()),
        })
        .collect();
    Batch::new(vec![Column::from_datums(ty, &d).unwrap()], d.len())
}

#[test]
fn casts_equal_the_row_evaluator() {
    let texts = [
        Some("ab"),
        None,
        Some(""),
        Some("日本語"),
        Some("abc  "),
        Some("é "),
        Some("abcd"),
        Some("日本語é"),
    ];
    let env = Env::default();
    for from in [SqlType::TEXT, SqlType::BPCHAR] {
        let b = strings(from, &texts);
        for to in [
            SqlType::bpchar(1),
            SqlType::bpchar(3),
            SqlType::bpchar(9),
            SqlType::BPCHAR,
            SqlType::TEXT,
            SqlType::of(TypeKind::Varchar),
            SqlType::varchar(3),
        ] {
            for e in [Expr::col(0).cast(to), Expr::col(0).assign_cast(to)] {
                compare_one(&e, &b, None, &env);
                // Without the rows that are too long for three.
                compare_one(&e, &b, Some(&[0, 1, 3, 4, 5]), &env);
                compare_one(&e, &b, Some(&[7]), &env);
            }
        }
    }
}

/// Padding is reserved before it is written, and held as long as the
/// column lives; by the kernel, inside a choice and for a constant alike.
#[test]
fn a_padded_column_is_counted_against_the_budget() {
    let rows = 1024;
    let b = strings(SqlType::TEXT, &vec![Some("x"); rows]);
    let constant = Expr::lit(Datum::Text("x".into()));
    let width = 2 * FREE / rows;
    for (make, name) in [
        (Expr::col(0), "kernel"),
        (Expr::Coalesce(vec![Expr::col(0)]), "a choice"),
        (constant, "constant"),
    ] {
        let to = |n: usize| make_cast(&make, SqlType::bpchar(n as i32));
        let run = |n: usize, budget: &MemoryBudget| {
            let env = Env {
                budget: Some(budget),
                ..Env::default()
            };
            eval(&to(n), &b, Sel::All(rows), &env)?.into_column(rows, Sel::All(rows), &env)
        };
        let budget = MemoryBudget::new(2 * FREE);
        let c = run(width, &budget).unwrap();
        assert_eq!(budget.used(), 2 * FREE, "{name}");
        let copy = c.clone();
        drop(c);
        assert_eq!(budget.used(), 2 * FREE, "{name}");
        drop(copy);
        assert_eq!(budget.used(), 0, "{name}");
        let e = run(width + 1, &budget).unwrap_err();
        assert_eq!(e.state, SqlState::OutOfMemory, "{name}");
        assert_eq!(budget.used(), 0, "{name}");
        // An ordinary column is not counted.
        let c = run(width / 2, &budget).unwrap();
        assert_eq!((c.len(), budget.used()), (rows, 0), "{name}");
    }
}

/// `e` cast to `to`, inside a `COALESCE` where `e` is one.
fn make_cast(e: &Expr, to: SqlType) -> Expr {
    match e {
        Expr::Coalesce(args) => {
            let first = args[0].clone().cast(to);
            Expr::Coalesce(vec![first, Expr::null(to)])
        }
        e => e.clone().cast(to),
    }
}
