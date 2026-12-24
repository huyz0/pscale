//! The rows of several inputs, one after the other.

use super::ops::{run, show, table};
use crate::error::SqlState;
use crate::expr::{BinaryOp, Expr};
use crate::memory::MemoryBudget;
use crate::plan::{PhysicalPlan, SortKey, TableRef};
use crate::testgen::source::MemSource;
use crate::types::{Datum, Field, SqlType};

fn ints(v: impl Iterator<Item = i64>) -> Vec<Vec<Datum>> {
    v.map(|i| vec![Datum::Int8(i)]).collect()
}

/// Three tables of numbers, the second empty, and the scan of each.
fn three() -> (MemSource, Vec<PhysicalPlan>, Vec<Vec<Datum>>) {
    let mut src = MemSource::new();
    let parts = [ints(0..5_000), Vec::new(), ints(3_000..9_000)];
    let mut scans = Vec::new();
    for (id, rows) in (20..).zip(&parts) {
        let t = TableRef {
            id,
            ..table(vec![Field::new("x", SqlType::INT8, false)])
        };
        src.insert(&t, rows).unwrap();
        scans.push(PhysicalPlan::SeqScan {
            table: t,
            projection: vec![0],
            filter: None,
        });
    }
    (src, scans, parts.concat())
}

fn append(inputs: Vec<PhysicalPlan>) -> PhysicalPlan {
    PhysicalPlan::Append {
        inputs,
        schema: vec![Field::new("y", SqlType::INT8, true)],
    }
}

fn budget() -> MemoryBudget {
    MemoryBudget::new(1 << 24)
}

#[test]
fn an_append_gives_each_inputs_rows_in_turn() {
    let (src, scans, rows) = three();
    let plan = append(scans);
    assert_eq!(plan.schema().unwrap()[0].name, "y");
    assert_eq!(show(&run(&plan, &src, &budget()).unwrap()), show(&rows));
    assert!(run(&append(vec![]), &src, &budget()).unwrap().is_empty());
}

#[test]
fn an_input_is_not_read_before_it_is_needed() {
    let (src, scans, rows) = three();
    // Its first row fails.
    let fails = PhysicalPlan::Project {
        input: Box::new(scans[0].clone()),
        exprs: vec![(
            Expr::lit(Datum::Int8(1)).binary(BinaryOp::Div, Expr::col(0)),
            "x".into(),
        )],
    };
    let first = |n: i64| PhysicalPlan::Limit {
        input: Box::new(append(vec![scans[0].clone(), fails.clone()])),
        limit: Some(Expr::lit(Datum::Int8(n))),
        offset: None,
    };
    let got = run(&first(5_000), &src, &budget()).unwrap();
    assert_eq!(show(&got), show(&rows[..5_000]));
    let e = run(&first(5_001), &src, &budget()).unwrap_err();
    assert_eq!(e.state, SqlState::DivisionByZero);
}

#[test]
fn the_first_of_a_sorted_append_come_from_every_input() {
    let (src, scans, mut rows) = three();
    let plan = PhysicalPlan::Limit {
        input: Box::new(PhysicalPlan::Sort {
            input: Box::new(append(scans)),
            keys: vec![SortKey {
                expr: Expr::col(0),
                descending: true,
                nulls_first: false,
            }],
        }),
        limit: Some(Expr::lit(Datum::Int8(4_100))),
        offset: None,
    };
    rows.sort_by_key(|r| match r[0] {
        Datum::Int8(v) => -v,
        _ => 0,
    });
    let got = run(&plan, &src, &budget()).unwrap();
    assert_eq!(show(&got), show(&rows[..4_100]));
}

#[test]
fn inputs_of_other_types_or_widths_are_refused() {
    let (_, scans, _) = three();
    let one = |ty| PhysicalPlan::Values {
        schema: vec![Field::new("x", ty, true)],
        rows: vec![],
    };
    let two = PhysicalPlan::Values {
        schema: vec![Field::new("x", SqlType::INT8, true); 2],
        rows: vec![],
    };
    let build = |inputs| crate::ops::build(&append(inputs), &budget()).map(|_| ());
    assert!(build(vec![scans[0].clone(), one(SqlType::INT8)]).is_ok());
    for wrong in [one(SqlType::INT4), two] {
        let e = build(vec![scans[0].clone(), wrong]).unwrap_err();
        assert_eq!(e.state, SqlState::DatatypeMismatch, "{e:?}");
    }
}

#[test]
fn an_input_read_to_its_end_keeps_no_memory() {
    let (src, scans, _) = three();
    let grouped = PhysicalPlan::HashAggregate {
        input: Box::new(scans[2].clone()),
        group_by: vec![(Expr::col(0), "x".into())],
        aggs: vec![],
    };
    let enough = |inputs: usize, bytes: usize| {
        let plan = append(vec![grouped.clone(); inputs]);
        run(&plan, &src, &MemoryBudget::new(bytes)).is_ok()
    };
    let one = (10..30).map(|b| 1 << b).find(|b| enough(1, *b)).unwrap();
    assert!(!enough(1, one / 2));
    assert!(enough(20, one), "{one} bytes do for one input");
}
