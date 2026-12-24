//! The first rows of a sort out of those that an index says are near.

use std::sync::Mutex;

use super::ops::table;
use crate::error::Result;
use crate::expr::{BinaryOp, Expr};
use crate::memory::MemoryBudget;
use crate::ops::{Context, KeyEnd, RowCursor, TableSource, build, collect};
use crate::plan::{IndexRef, Measure, NearRef, PhysicalPlan, SortKey, TableRef};
use crate::scalar::eval::Env;
use crate::testgen::source::MemSource;
use crate::types::{Datum, Field, SqlType};

/// The rows from 0 to `rows` of a table, of which an index knows the first `known`. Of the last ones it
/// also gives one that is far, since what an index says is not exact.
struct Known {
    source: MemSource,
    rows: i64,
    known: i64,
    /// What was read: of the index how many rows, of the table 0.
    read: Mutex<Vec<usize>>,
}

impl TableSource for Known {
    fn scan(&self, table: &TableRef) -> Result<Box<dyn RowCursor + Send>> {
        self.read.lock().unwrap().push(0);
        self.source.scan(table)
    }

    fn get(&self, table: &TableRef, key: &[Datum], row: &mut Vec<u8>) -> Result<bool> {
        self.source.get(table, key, row)
    }

    fn range(
        &self,
        table: &TableRef,
        index: &IndexRef,
        lo: Option<KeyEnd<'_>>,
        hi: Option<KeyEnd<'_>>,
    ) -> Result<Box<dyn RowCursor + Send>> {
        self.source.range(table, index, lo, hi)
    }

    fn nearest(
        &self,
        table: &TableRef,
        index: &NearRef,
        query: &Datum,
        rows: usize,
    ) -> Result<Option<Box<dyn RowCursor + Send>>> {
        assert_eq!((index.id, query), (9, &Datum::Int8(3)));
        self.read.lock().unwrap().push(rows);
        let rows = rows as i64;
        if rows > self.known {
            return Ok(None);
        }
        let mut near = MemSource::new();
        let rows = (0..rows - 1).chain([self.rows - 1]).map(row);
        near.insert(table, &rows.collect::<Vec<_>>())?;
        near.scan(table).map(Some)
    }
}

fn row(i: i64) -> Vec<Datum> {
    vec![Datum::Int8(i), Datum::Int8(i % 10)]
}

/// `select k from t where v < below order by k limit limit offset 1`, over 5,000 rows, and what it read.
fn run(known: i64, below: i64, limit: Option<i64>, query: Expr) -> (Vec<i64>, Vec<usize>) {
    let t = table(vec![
        Field::new("k", SqlType::INT8, true),
        Field::new("v", SqlType::INT8, true),
    ]);
    let mut source = Known {
        source: MemSource::new(),
        rows: 5_000,
        known,
        read: Mutex::default(),
    };
    source
        .source
        .insert(&t, &(0..source.rows).map(row).collect::<Vec<_>>())
        .unwrap();
    let scan = PhysicalPlan::SeqScan {
        table: t,
        projection: vec![0],
        filter: Some(Expr::col(1).binary(BinaryOp::Lt, Expr::lit(Datum::Int8(below)))),
    };
    let sort = PhysicalPlan::Sort {
        input: Box::new(scan),
        keys: vec![SortKey {
            expr: Expr::col(0),
            descending: false,
            nulls_first: false,
        }],
    };
    let plan = PhysicalPlan::Limit {
        input: Box::new(PhysicalPlan::Nearest {
            input: Box::new(sort),
            index: NearRef {
                id: 9,
                name: "near".into(),
                column: 0,
                measure: Measure::L2,
            },
            query,
        }),
        limit: limit.map(|n| Expr::lit(Datum::Int8(n))),
        offset: Some(Expr::lit(Datum::Int8(1))),
    };
    let budget = MemoryBudget::new(1 << 24);
    let cx = Context {
        env: Env::default(),
        source: &source,
        interrupt: None,
    };
    let mut op = build(&plan, &budget).unwrap();
    let rows = collect(op.as_mut(), &cx).unwrap();
    drop(op);
    assert_eq!(budget.used(), 0);
    let key = |r: &Vec<Datum>| match r[..] {
        [Datum::Int8(k)] => k,
        _ => panic!("{r:?}"),
    };
    (
        rows.iter().map(key).collect(),
        source.read.into_inner().unwrap(),
    )
}

fn three() -> Expr {
    Expr::lit(Datum::Int8(3))
}

#[test]
fn the_near_rows_are_sorted_and_no_others_read() {
    // Four are wanted, one of them to skip; the far one that comes with them is the last.
    let (rows, read) = run(5_000, 10, Some(3), three());
    assert_eq!((rows, read), (vec![1, 2, 4_999], vec![4]));
}

#[test]
fn rows_that_the_conditions_drop_make_it_look_at_more() {
    // Of the first four are two below 2, then of the next ones the last and a third, and at last enough.
    let (rows, read) = run(5_000, 2, Some(3), three());
    assert_eq!((rows, read), (vec![1, 10, 11], vec![4, 10, 25]));
    let (rows, read) = run(5_000, 1, Some(3), three());
    assert_eq!((rows, read), (vec![10, 20, 30], vec![4, 20, 50]));
}

#[test]
fn where_the_index_has_too_few_all_rows_are_sorted() {
    let (rows, read) = run(30, 1, Some(3), three());
    assert_eq!((rows, read), (vec![10, 20, 30], vec![4, 20, 50, 0]));
    // No row at all passes.
    let (rows, read) = run(5_000, 0, Some(3), three());
    assert_eq!(
        (rows, read),
        (vec![], vec![4, 20, 100, 500, 2_500, 12_500, 0])
    );
}

#[test]
fn an_index_is_not_asked_for_nothing_or_everything() {
    let (rows, read) = run(5_000, 10, None, three());
    assert_eq!((rows.len(), read), (4_999, vec![0]));
    let null = Expr::null(SqlType::INT8);
    let (rows, read) = run(5_000, 10, Some(2), null);
    assert_eq!((rows, read), (vec![1, 2], vec![0]));
}

#[test]
fn more_rows_than_a_batch_has_come_in_order() {
    let (rows, read) = run(5_000, 10, Some(4_000), three());
    assert_eq!(rows[..3_999], (1..4_000).collect::<Vec<_>>());
    assert_eq!((rows.len(), rows[3_999], read), (4_000, 4_999, vec![4_001]));
}
