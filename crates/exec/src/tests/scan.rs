//! Point and index scans: which rows a key or a range of an index finds.
//! Expected rows are what Postgres's comparisons give, a null never inside
//! a range on its column.

use std::sync::Arc;

use crate::error::{Result, SqlState};
use crate::expr::{BinaryOp, Expr};
use crate::memory::MemoryBudget;
use crate::ops::{run_query, sole_row};
use crate::plan::{IndexRef, KeyBound, PhysicalPlan, Query, TableRef};
use crate::scalar::eval::Env;
use crate::testgen::source::MemSource;
use crate::types::{Datum, Field, SqlType};

const NULL: Option<i32> = None;

fn table() -> Arc<TableRef> {
    Arc::new(TableRef {
        id: 1,
        name: "t".into(),
        columns: vec![
            Field::new("id", SqlType::INT8, false),
            Field::new("a", SqlType::INT4, true),
            Field::new("b", SqlType::INT4, true),
        ],
        primary_key: vec![0],
    })
}

/// `(id, a, b)`: id is the row's place in `(a, b)` order, nulls last.
fn source() -> MemSource {
    let rows = [
        (4, Some(2), Some(2)),
        (0, Some(1), Some(1)),
        (5, Some(2), NULL),
        (1, Some(1), Some(5)),
        (7, NULL, Some(1)),
        (2, Some(1), NULL),
        (6, Some(3), Some(0)),
        (3, Some(2), Some(1)),
    ];
    let d = |v: Option<i32>| v.map_or(Datum::Null, Datum::Int4);
    let rows: Vec<_> = rows
        .iter()
        .map(|&(id, a, b)| vec![Datum::Int8(id), d(a), d(b)])
        .collect();
    let mut src = MemSource::new();
    src.insert(&table(), &rows).unwrap();
    src
}

fn int4(v: Option<i32>) -> Expr {
    Expr::Literal {
        value: v.map_or(Datum::Null, Datum::Int4),
        ty: SqlType::INT4,
    }
}

fn run(root: PhysicalPlan, params: &[Datum]) -> Result<Vec<i64>> {
    let q = Query { init: vec![], root };
    let env = Env {
        params,
        ..Env::default()
    };
    let rows = run_query(&q, &MemoryBudget::new(1 << 20), env, &source())?;
    Ok(rows
        .iter()
        .map(|r| match r[..] {
            [Datum::Int8(i)] => i,
            ref r => panic!("{r:?}"),
        })
        .collect())
}

type End<'a> = Option<(&'a [Option<i32>], bool)>;

fn range(lo: End<'_>, hi: End<'_>, filter: Option<Expr>) -> Vec<i64> {
    let bound = |e: End<'_>| {
        e.map(|(values, inclusive)| KeyBound {
            values: values.iter().map(|&v| int4(v)).collect(),
            inclusive,
        })
    };
    let index = IndexRef {
        id: 9,
        name: "t_a_b".into(),
        columns: vec![1, 2],
        unique: false,
    };
    let plan = PhysicalPlan::IndexScan {
        table: (*table()).clone(),
        index,
        lo: bound(lo),
        hi: bound(hi),
        projection: vec![0],
        filter,
    };
    run(plan, &[]).unwrap()
}

#[test]
fn a_range_holds_the_keys_between_its_ends_in_index_order() {
    let (one, two): (&[_], &[_]) = (&[Some(1)], &[Some(2)]);
    assert_eq!(range(None, None, None), [0, 1, 2, 3, 4, 5, 6, 7]);
    assert_eq!(range(Some((two, true)), None, None), [3, 4, 5, 6], "a >= 2");
    assert_eq!(range(Some((two, false)), None, None), [6], "a > 2");
    assert_eq!(range(None, Some((two, false)), None), [0, 1, 2], "a < 2");
    let equal = range(Some((one, true)), Some((one, true)), None);
    assert_eq!(equal, [0, 1, 2], "a = 1");
    let within = range(Some((&[Some(1), Some(1)], false)), Some((one, true)), None);
    assert_eq!(within, [1], "a = 1 and b > 1: a null b is not");
    let both: &[_] = &[Some(2), Some(1)];
    assert_eq!(range(Some((both, true)), Some((both, true)), None), [3]);
    assert_eq!(range(Some((two, true)), Some((one, true)), None), [0; 0]);
}

#[test]
fn a_null_end_is_an_empty_range() {
    let null: &[_] = &[Some(1), NULL];
    assert_eq!(range(Some((null, true)), None, None), [0; 0]);
    assert_eq!(range(None, Some((null, true)), None), [0; 0]);
}

#[test]
fn a_filter_tests_the_rows_of_the_range() {
    let odd = bin(BinaryOp::Eq, Expr::col(2), int4(Some(1)));
    assert_eq!(range(Some((&[Some(2)], true)), None, Some(odd)), [3]);
    // One over no column gates the scan.
    let never = bin(BinaryOp::Eq, int4(Some(1)), int4(Some(2)));
    assert_eq!(range(None, None, Some(never)), [0; 0]);
}

fn get(key: Expr, filter: Option<Expr>) -> PhysicalPlan {
    PhysicalPlan::PkGet {
        table: (*table()).clone(),
        key: vec![key],
        projection: vec![0],
        filter,
    }
}

#[test]
fn a_key_finds_its_row_or_none() {
    let param = Expr::Param {
        index: 1,
        ty: SqlType::INT8,
    };
    let by = |v| run(get(param.clone(), None), &[v]).unwrap();
    assert_eq!(by(Datum::Int8(3)), [3]);
    assert_eq!(by(Datum::Int8(8)), [0; 0]);
    assert_eq!(by(Datum::Null), [0; 0]);
    let a_is = |v| bin(BinaryOp::Eq, Expr::col(1), int4(Some(v)));
    let three = Expr::lit(Datum::Int8(3));
    assert_eq!(run(get(three.clone(), Some(a_is(2))), &[]), Ok(vec![3]));
    assert_eq!(run(get(three, Some(a_is(1))), &[]), Ok(vec![]));
}

#[test]
fn a_plan_of_one_row_by_a_key_known_before_it_runs() {
    let of = |plan: &PhysicalPlan, values: &[Datum]| {
        let row = sole_row(plan, |n| values.get(n - 1).cloned());
        row.map(|(t, key)| (t.id, key))
    };
    let param = Expr::Param {
        index: 2,
        ty: SqlType::INT8,
    };
    let (seven, id) = (Datum::Int8(7), table().id);
    let above = |input| PhysicalPlan::Project {
        input: Box::new(PhysicalPlan::Filter {
            input: Box::new(input),
            predicate: Expr::lit(Datum::Bool(true)),
        }),
        exprs: vec![(Expr::col(0), "k".into())],
    };
    let by_param = above(get(param.clone(), None));
    let values = [Datum::Null, seven.clone()];
    assert_eq!(of(&by_param, &values), Some((id, vec![seven.clone()])));
    let by_value = get(Expr::lit(seven.clone()), None);
    assert_eq!(of(&by_value, &[]), Some((id, vec![seven.clone()])));
    // One that is not there, that finds nothing, that is computed; and other plans.
    assert_eq!(of(&by_param, &values[..1]), None);
    assert_eq!(of(&by_param, &[seven, Datum::Null]), None);
    let sum = bin(BinaryOp::Add, param.clone(), param);
    assert_eq!(of(&get(sum, None), &values), None);
    let all = PhysicalPlan::SeqScan {
        table: (*table()).clone(),
        projection: vec![0],
        filter: None,
    };
    assert_eq!(of(&all, &values), None);
}

#[test]
fn a_key_that_raises_fails_the_query() {
    let int8 = |v| Expr::lit(Datum::Int8(v));
    let raises = bin(BinaryOp::Div, int8(1), int8(0));
    let err = run(get(raises, None), &[]).unwrap_err();
    assert_eq!(err.state, SqlState::DivisionByZero);
}

fn bin(op: BinaryOp, l: Expr, r: Expr) -> Expr {
    l.binary(op, r)
}
