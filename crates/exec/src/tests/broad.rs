//! Scans by an index that find so many rows that the whole table is read instead: the same rows,
//! and only where nothing asks for the index's order or for a few of them.

use std::sync::atomic::{AtomicUsize, Ordering};

use super::join::sorted;
use super::ops::table;
use crate::error::{ExecError, Result};
use crate::expr::{BinaryOp, Expr};
use crate::memory::MemoryBudget;
use crate::ops::{Context, KeyEnd, RowCursor, TableSource, build, collect};
use crate::plan::{IndexRef, JoinKind, KeyBound, KeyPart, PhysicalPlan, TableRef};
use crate::scalar::eval::Env;
use crate::testgen::source::MemSource;
use crate::types::array::{self, Dim};
use crate::types::{Datum, Field, SqlType, TypeKind};

/// What an index finds, said to be most of the table; whether it has the columns `id`, `a` and `b` that
/// are read.
struct Broad(Box<dyn RowCursor + Send>, [bool; 3]);

impl RowCursor for Broad {
    fn next_row(&mut self) -> Result<Option<&[u8]>> {
        self.0.next_row()
    }

    fn is_broad(&mut self) -> Result<bool> {
        Ok(true)
    }

    fn covers(&mut self, table: &TableRef, index: &IndexRef, wanted: &[bool]) -> bool {
        assert_eq!((table.columns.len(), index.id), (3, 9));
        wanted.iter().zip(self.1).all(|(w, has)| has || !w)
    }

    fn turn(&mut self) -> Result<()> {
        Ok(())
    }
}

/// Counts the scans of whole tables. Every index finds many rows if it is `broad`.
struct Source {
    source: MemSource,
    broad: bool,
    /// Which columns the index has, it says.
    has: [bool; 3],
    scans: AtomicUsize,
}

impl Source {
    fn found(&self, rows: Box<dyn RowCursor + Send>) -> Box<dyn RowCursor + Send> {
        match self.broad {
            true => Box::new(Broad(rows, self.has)),
            false => rows,
        }
    }
}

impl TableSource for Source {
    fn scan(&self, table: &TableRef) -> Result<Box<dyn RowCursor + Send>> {
        self.scans.fetch_add(1, Ordering::Relaxed);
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
        Ok(self.found(self.source.range(table, index, lo, hi)?))
    }

    fn probe(
        &self,
        table: &TableRef,
        index: &IndexRef,
        keys: &[Vec<Datum>],
    ) -> Result<Box<dyn RowCursor + Send>> {
        Ok(self.found(self.source.probe(table, index, keys)?))
    }
}

/// `(id, a, b)`, with every pair of `a` and `b` from 0 to 3 and null, twice.
fn numbers() -> (MemSource, TableRef) {
    let mut t = table(vec![
        Field::new("id", SqlType::INT8, false),
        Field::new("a", SqlType::INT4, true),
        Field::new("b", SqlType::INT4, true),
    ]);
    t.primary_key = vec![0];
    let value = |v: i32| if v == 4 { Datum::Null } else { Datum::Int4(v) };
    let row = |i: i32| vec![Datum::Int8(i.into()), value(i % 5), value(i / 5 % 5)];
    let mut source = MemSource::new();
    source
        .insert(&t, &(0..50).map(row).collect::<Vec<_>>())
        .unwrap();
    (source, t)
}

fn by_a_b() -> IndexRef {
    IndexRef {
        id: 9,
        name: "t_a_b".into(),
        columns: vec![1, 2],
        unique: false,
    }
}

fn int(v: i32) -> Expr {
    Expr::Literal {
        value: Datum::Int4(v),
        ty: SqlType::INT4,
    }
}

/// The rows of `plan`, sorted, and how many tables it read whole.
fn read(plan: &PhysicalPlan, broad: bool, few: bool) -> (Vec<String>, usize) {
    read_with(plan, broad, few, [false; 3])
}

/// The same with an index that has the columns `has`.
fn read_with(plan: &PhysicalPlan, broad: bool, few: bool, has: [bool; 3]) -> (Vec<String>, usize) {
    let source = Source {
        source: numbers().0,
        broad,
        has,
        scans: AtomicUsize::new(0),
    };
    let cx = Context {
        env: Env::default(),
        source: &source,
        interrupt: None,
    };
    let mut op = build(plan, &MemoryBudget::new(1 << 20)).unwrap();
    if few {
        op.expect(1);
    }
    let rows = sorted(collect(op.as_mut(), &cx).unwrap());
    (rows, source.scans.into_inner())
}

fn same_rows(plan: &PhysicalPlan) -> usize {
    let ((by_index, none), (by_table, scans)) = (read(plan, false, false), read(plan, true, false));
    assert_eq!(by_index, by_table, "{plan:?}");
    assert_eq!((none, scans), (0, 1), "{plan:?}");
    by_index.len()
}

fn range(lo: Option<KeyBound>, hi: Option<KeyBound>, not_null: bool) -> PhysicalPlan {
    PhysicalPlan::IndexScan {
        table: numbers().1,
        index: by_a_b(),
        lo,
        hi,
        not_null,
        backward: false,
        ordered: false,
        projection: vec![0],
        filter: None,
    }
}

fn probe(key: Vec<KeyPart>) -> PhysicalPlan {
    PhysicalPlan::IndexProbe {
        table: numbers().1,
        index: by_a_b(),
        key,
        backward: false,
        ordered: false,
        projection: vec![0],
        filter: None,
    }
}

#[test]
fn the_table_has_the_rows_of_every_range() {
    let end = |values: &[i32], inclusive| {
        let values = values.iter().map(|v| int(*v)).collect();
        Some(KeyBound { values, inclusive })
    };
    let mut rows = Vec::new();
    for not_null in [false, true] {
        for (lo, hi) in [
            (end(&[1], true), end(&[1], true)),
            (end(&[1], false), None),
            (end(&[1], true), end(&[3], false)),
            (None, end(&[2], true)),
            (end(&[1, 2], true), end(&[1, 2], true)),
            (end(&[1, 0], false), end(&[1, 3], true)),
            (end(&[1, 1], true), end(&[1], true)),
            (end(&[1], true), end(&[1, 1], false)),
            (None, None),
        ] {
            // No column is left whose nulls could be left out.
            let whole = |e: &Option<KeyBound>| e.as_ref().is_some_and(|e| e.values.len() == 2);
            if !(not_null && whole(&lo) && whole(&hi)) {
                rows.push(same_rows(&range(lo, hi, not_null)));
            }
        }
    }
    let all = [10, 20, 20, 30, 2, 6, 6, 2, 50];
    assert_eq!(rows[..9], all);
    assert_eq!((rows[9], rows.last()), (8, Some(&40)));
}

#[test]
fn the_table_has_the_rows_of_every_key() {
    let one = |v| KeyPart::One(int(v));
    let array = |v: &[i32]| {
        let dim = Dim {
            len: v.len() as i32,
            lower: 1,
        };
        let item = |i: usize| Ok::<_, ExecError>(Datum::Int4(v[i]));
        let values = array::build(TypeKind::Int4, &[dim], item).unwrap();
        KeyPart::Array(Expr::lit(Datum::Array(values)))
    };
    let list = KeyPart::List(vec![int(3), int(0), int(3)]);
    assert_eq!(same_rows(&probe(vec![list.clone()])), 20);
    assert_eq!(same_rows(&probe(vec![one(1), list])), 4);
    assert_eq!(same_rows(&probe(vec![array(&[1, 2]), one(0)])), 4);
}

#[test]
fn many_keys_keep_the_index() {
    let keys = |n| probe(vec![KeyPart::List((0..n).map(int).collect())]);
    assert_eq!(read(&keys(16), true, false).1, 1);
    assert_eq!(read(&keys(17), true, false).1, 0);
}

#[test]
fn what_the_index_stood_for_is_tested_before_the_filter() {
    let end = || {
        let values = vec![int(1)];
        Some(KeyBound {
            values,
            inclusive: true,
        })
    };
    let mut plan = range(end(), end(), false);
    // It fails for the rows with a = 0, which the index does not find.
    let filter = int(6).binary(BinaryOp::Div, Expr::col(1));
    let filter = filter.binary(BinaryOp::Gt, Expr::col(2));
    if let PhysicalPlan::IndexScan { filter: f, .. } = &mut plan {
        *f = Some(filter);
    }
    assert_eq!(same_rows(&plan), 8);
}

#[test]
fn an_order_or_a_few_rows_keep_the_index() {
    let (mut scan, mut keys) = (range(None, None, false), probe(vec![KeyPart::One(int(1))]));
    for plan in [&mut scan, &mut keys] {
        assert_eq!(read(plan, true, true).1, 0, "a few rows");
        if let PhysicalPlan::IndexScan { ordered, .. } | PhysicalPlan::IndexProbe { ordered, .. } =
            plan
        {
            *ordered = true;
        }
        assert_eq!(read(plan, true, false).1, 0, "the index's order");
    }
}

#[test]
fn a_join_by_key_reads_the_table_whole() {
    let all = |projection| PhysicalPlan::SeqScan {
        table: numbers().1,
        projection,
        filter: None,
    };
    let few = PhysicalPlan::Values {
        schema: vec![Field::new("v", SqlType::INT4, true)],
        rows: (1..3).map(|v| vec![int(v)]).collect(),
    };
    let keyed = PhysicalPlan::Keyed {
        input: Box::new(all(vec![1, 0])),
        index: by_a_b(),
        pins: 0,
        one: false,
        only: false,
    };
    let join = |l: &PhysicalPlan, r: &PhysicalPlan| PhysicalPlan::HashJoin {
        left: Box::new(l.clone()),
        right: Box::new(r.clone()),
        kind: JoinKind::Inner,
        keys: vec![(Expr::col(0), Expr::col(0))],
        residual: None,
    };
    assert_eq!(same_rows(&join(&keyed, &few)), 20);
    assert_eq!(same_rows(&join(&few, &keyed)), 20);
    let mut index_only = keyed;
    if let PhysicalPlan::Keyed { only, .. } = &mut index_only {
        *only = true;
    }
    assert_eq!(read(&join(&few, &index_only), true, false).1, 0);
}

#[test]
fn an_index_that_has_all_that_is_read_is_never_too_broad() {
    let few = PhysicalPlan::Values {
        schema: vec![Field::new("v", SqlType::INT4, true)],
        rows: (1..3).map(|v| vec![int(v)]).collect(),
    };
    let join = |projection| PhysicalPlan::HashJoin {
        left: Box::new(few.clone()),
        right: Box::new(PhysicalPlan::Keyed {
            input: Box::new(PhysicalPlan::SeqScan {
                table: numbers().1,
                projection,
                filter: None,
            }),
            index: by_a_b(),
            pins: 0,
            one: false,
            only: false,
        }),
        kind: JoinKind::Inner,
        keys: vec![(Expr::col(0), Expr::col(0))],
        residual: None,
    };
    let filtered = |mut plan| {
        if let PhysicalPlan::IndexScan { filter, .. } | PhysicalPlan::IndexProbe { filter, .. } =
            &mut plan
        {
            *filter = Some(Expr::col(2).binary(BinaryOp::Gt, int(1)));
        }
        plan
    };
    let all = || range(None, None, false);
    let one = || probe(vec![KeyPart::One(int(1))]);
    let scans = |plan: &PhysicalPlan, has| {
        let (rows, scans) = read_with(plan, true, false, has);
        assert_eq!(rows, read(plan, false, false).0);
        scans
    };
    let (id, id_b, id_a) = (
        [true, false, false],
        [true, false, true],
        [true, true, false],
    );
    for plan in [all(), one()] {
        assert_eq!(scans(&plan, id), 0);
        assert_eq!(scans(&plan, [false, true, true]), 1);
        // A filter reads its columns too.
        let plan = filtered(plan);
        assert_eq!(scans(&plan, id), 1);
        assert_eq!(scans(&plan, id_b), 0);
    }
    assert_eq!(scans(&join(vec![1, 0]), id_a), 0);
    assert_eq!(scans(&join(vec![1, 0, 2]), id_a), 1);
}
