//! Point and index scans: which rows a key or a range of an index finds.
//! Expected rows are what Postgres's comparisons give, a null never inside
//! a range on its column.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::error::{Result, SqlState};
use crate::expr::{BinaryOp, Expr};
use crate::memory::MemoryBudget;
use crate::ops::{KeyEnd, RowCursor, TableSource, run_query, sole_row};
use crate::plan::{IndexRef, KeyBound, KeyPart, PhysicalPlan, Query, TableRef};
use crate::scalar::eval::Env;
use crate::testgen::source::MemSource;
use crate::types::{Datum, Field, SqlType, TypeKind};

const NULL: Option<i32> = None;

fn table() -> Arc<TableRef> {
    Arc::new(TableRef {
        alias: None,
        id: 1,
        name: "t".into(),
        columns: vec![
            Field::new("id", SqlType::INT8, false),
            Field::new("a", SqlType::INT4, true),
            Field::new("b", SqlType::INT4, true),
        ],
        primary_key: vec![0],
        short: None,
        scan: 0,
        heap: 0,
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
    run(scan(lo, hi, filter, false, false), &[]).unwrap()
}

fn scan(
    lo: End<'_>,
    hi: End<'_>,
    filter: Option<Expr>,
    not_null: bool,
    backward: bool,
) -> PhysicalPlan {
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
    PhysicalPlan::IndexScan {
        table: (*table()).clone(),
        index,
        lo: bound(lo),
        hi: bound(hi),
        not_null,
        backward,
        ordered: false,
        projection: vec![0],
        filter,
    }
}

#[test]
fn a_range_is_read_from_its_end_and_without_its_nulls() {
    let (one, two): (End<'_>, End<'_>) = (Some((&[Some(1)], true)), Some((&[Some(2)], false)));
    let ids =
        |lo, hi, not_null, backward| run(scan(lo, hi, None, not_null, backward), &[]).unwrap();
    assert_eq!(ids(None, None, false, true), [7, 6, 5, 4, 3, 2, 1, 0]);
    assert_eq!(ids(None, None, true, true), [6, 5, 4, 3, 2, 1, 0]);
    assert_eq!(ids(None, None, true, false), [0, 1, 2, 3, 4, 5, 6]);
    // Of `a = 1`, the nulls of b.
    assert_eq!(ids(one, one, false, true), [2, 1, 0]);
    assert_eq!(ids(one, one, true, true), [1, 0]);
    // An end that tests a column leaves its nulls out by itself.
    assert_eq!(ids(one, None, true, false), [0, 1, 2, 3, 4, 5, 6]);
    assert_eq!(ids(None, two, true, true), [2, 1, 0]);
}

/// [`source`], and how many rows its cursors were told that they are read for.
struct Told(MemSource, Arc<AtomicUsize>);

struct Listens(Box<dyn RowCursor + Send>, Arc<AtomicUsize>);

impl RowCursor for Listens {
    fn next_row(&mut self) -> Result<Option<&[u8]>> {
        self.0.next_row()
    }

    fn expect(&mut self, rows: usize) {
        self.1.store(rows, Ordering::Relaxed);
    }
}

impl TableSource for Told {
    fn scan(&self, table: &TableRef) -> Result<Box<dyn RowCursor + Send>> {
        self.0.scan(table)
    }

    fn get(&self, table: &TableRef, key: &[Datum], row: &mut Vec<u8>) -> Result<bool> {
        self.0.get(table, key, row)
    }

    fn range(
        &self,
        table: &TableRef,
        index: &IndexRef,
        lo: Option<KeyEnd<'_>>,
        hi: Option<KeyEnd<'_>>,
    ) -> Result<Box<dyn RowCursor + Send>> {
        let rows = self.0.range(table, index, lo, hi)?;
        Ok(Box::new(Listens(rows, Arc::clone(&self.1))))
    }

    fn probe(
        &self,
        table: &TableRef,
        index: &IndexRef,
        keys: &[Vec<Datum>],
    ) -> Result<Box<dyn RowCursor + Send>> {
        self.0.probe(table, index, keys)
    }
}

#[test]
fn a_scan_is_told_how_many_rows_a_limit_takes() {
    let told = |input, limit: i64, offset: i64| {
        let root = PhysicalPlan::Limit {
            input: Box::new(input),
            limit: Some(Expr::lit(Datum::Int8(limit))),
            offset: Some(Expr::lit(Datum::Int8(offset))),
        };
        let rows = Arc::new(AtomicUsize::new(0));
        let src = Told(source(), Arc::clone(&rows));
        let q = Query { init: vec![], root };
        run_query(&q, &MemoryBudget::new(1 << 20), Env::default(), &src).unwrap();
        rows.load(Ordering::Relaxed)
    };
    let all = |filter| scan(None, None, filter, false, false);
    assert_eq!(told(all(None), 2, 0), 2);
    assert_eq!(told(all(None), 2, 3), 5, "it reads the skipped ones too");
    let one = bin(BinaryOp::Eq, Expr::col(2), int4(Some(1)));
    assert_eq!(told(all(Some(one)), 2, 0), 8, "one in four may pass");
    assert_eq!(told(all(None), 1 << 40, 0), 0, "nothing for a full batch");
}

#[test]
fn several_keys_are_read_from_the_last() {
    let mut root = scan(None, None, None, false, true);
    if let PhysicalPlan::IndexScan { table, index, .. } = root {
        root = PhysicalPlan::IndexProbe {
            table,
            index,
            key: vec![list(&[Some(3), Some(1)])],
            backward: true,
            ordered: false,
            projection: vec![0],
            filter: None,
        };
    }
    let env = Env::default();
    let q = Query { init: vec![], root };
    let rows = run_query(&q, &MemoryBudget::new(1 << 20), env, &source()).unwrap();
    let want: Vec<_> = [6, 2, 1, 0].map(|i| vec![Datum::Int8(i)]).into();
    assert_eq!(rows, want);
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

fn probe(key: Vec<KeyPart>, filter: Option<Expr>, budget: usize) -> Result<Vec<i64>> {
    let root = PhysicalPlan::IndexProbe {
        table: (*table()).clone(),
        index: IndexRef {
            id: 9,
            name: "t_a_b".into(),
            columns: vec![1, 2],
            unique: false,
        },
        key,
        backward: false,
        ordered: false,
        projection: vec![0],
        filter,
    };
    let q = Query { init: vec![], root };
    let budget = MemoryBudget::new(budget);
    let env = Env {
        budget: Some(&budget),
        ..Env::default()
    };
    let rows = run_query(&q, &budget, env, &source())?;
    let id = |r: &Vec<Datum>| match r[..] {
        [Datum::Int8(i)] => i,
        ref r => panic!("{r:?}"),
    };
    Ok(rows.iter().map(id).collect())
}

fn list(values: &[Option<i32>]) -> KeyPart {
    KeyPart::List(values.iter().map(|&v| int4(v)).collect())
}

/// An array literal of `values`.
fn array(values: &str) -> KeyPart {
    let ty = SqlType::of(TypeKind::Int4.array().expect("has arrays"));
    KeyPart::Array(Expr::lit(Datum::Text(values.into())).cast(ty))
}

#[test]
fn several_keys_find_the_rows_of_each_once_in_index_order() {
    let run = |key| probe(key, None, 1 << 20).unwrap();
    assert_eq!(run(vec![list(&[Some(3), Some(1)])]), [0, 1, 2, 6]);
    let again = [Some(2), Some(9), Some(2), NULL];
    assert_eq!(
        run(vec![list(&again)]),
        [3, 4, 5],
        "9 and null find nothing"
    );
    assert_eq!(run(vec![list(&[NULL])]), [0; 0]);
    assert_eq!(run(vec![array("{3,NULL,1,3}")]), [0, 1, 2, 6]);
    assert_eq!(run(vec![array("{}")]), [0; 0]);
    // With a value of the next column, or with several.
    let one = || KeyPart::One(int4(Some(1)));
    assert_eq!(run(vec![list(&[Some(2), Some(1)]), one()]), [0, 3]);
    assert_eq!(run(vec![one(), list(&[Some(5), Some(1), NULL])]), [0, 1]);
    let both = vec![list(&[Some(1), Some(2)]), array("{1,2}")];
    assert_eq!(run(both), [0, 3, 4]);
    let null = vec![list(&[Some(1), Some(2)]), KeyPart::One(int4(NULL))];
    assert_eq!(run(null), [0; 0]);
}

#[test]
fn a_filter_tests_the_rows_of_several_keys() {
    let one = bin(BinaryOp::Eq, Expr::col(2), int4(Some(1)));
    let key = vec![list(&[Some(1), Some(2)])];
    assert_eq!(probe(key, Some(one), 1 << 20), Ok(vec![0, 3]));
}

#[test]
fn keys_past_the_memory_allowed_refuse_the_query() {
    let many = || array(&format!("{{{}1}}", "1,".repeat(999)));
    assert_eq!(probe(vec![many()], None, 1 << 20), Ok(vec![0, 1, 2]));
    let err = probe(vec![many(), many()], None, 1 << 20).unwrap_err();
    assert_eq!(err.state, SqlState::OutOfMemory);
}
