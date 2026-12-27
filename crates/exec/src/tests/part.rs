//! Scans of a divided table that hold its columns to one value: they ask for the partition, and read that
//! by its own number and by its own index.

use std::sync::Mutex;

use super::ops::table;
use crate::error::Result;
use crate::expr::{BinaryOp, Expr, UnaryOp};
use crate::memory::MemoryBudget;
use crate::ops::{Context, KeyEnd, RowCursor, TableSource, build, collect};
use crate::plan::{IndexRef, KeyBound, KeyPart, PhysicalPlan, Pin, Query, TableRef};
use crate::scalar::eval::Env;
use crate::testgen::source::MemSource;
use crate::types::{Datum, Field, SqlType};

const PART: u64 = 77;

/// Says that table [`PART`] has all rows of any with a value for `a`.
struct Source {
    source: MemSource,
    asked: Mutex<Vec<Pin>>,
    read: Mutex<Vec<(u64, u64)>>,
}

impl Source {
    fn note(&self, table: &TableRef, index: u64) {
        self.read.lock().unwrap().push((table.id, index));
    }
}

/// The same table, not divided.
fn whole(t: &TableRef) -> TableRef {
    TableRef {
        heap: 0,
        ..t.clone()
    }
}

impl TableSource for Source {
    fn part(
        &self,
        table: &TableRef,
        held: &dyn Fn(&[usize]) -> Option<Vec<Datum>>,
        indexes: &mut [&mut IndexRef],
    ) -> Result<Option<TableRef>> {
        let pins = [2, 1, 0].map(|c| Some((c, held(&[c])?.remove(0))));
        self.asked
            .lock()
            .unwrap()
            .extend(pins.into_iter().flatten());
        if held(&[1]).is_none() {
            return Ok(None);
        }
        indexes.iter_mut().for_each(|i| i.id = 10);
        Ok(Some(TableRef {
            id: PART,
            ..whole(table)
        }))
    }

    fn scan(&self, table: &TableRef) -> Result<Box<dyn RowCursor + Send>> {
        self.note(table, 0);
        self.source.scan(&whole(table))
    }

    fn get(&self, table: &TableRef, key: &[Datum], row: &mut Vec<u8>) -> Result<bool> {
        self.source.get(&whole(table), key, row)
    }

    fn range(
        &self,
        table: &TableRef,
        index: &IndexRef,
        lo: Option<KeyEnd<'_>>,
        hi: Option<KeyEnd<'_>>,
    ) -> Result<Box<dyn RowCursor + Send>> {
        self.note(table, index.id);
        self.source.range(&whole(table), index, lo, hi)
    }

    fn probe(
        &self,
        table: &TableRef,
        index: &IndexRef,
        keys: &[Vec<Datum>],
    ) -> Result<Box<dyn RowCursor + Send>> {
        self.note(table, index.id);
        self.source.probe(&whole(table), index, keys)
    }
}

fn divided() -> TableRef {
    let mut t = table(vec![
        Field::new("id", SqlType::INT4, false),
        Field::new("a", SqlType::INT4, true),
        Field::new("b", SqlType::INT4, true),
    ]);
    t.primary_key = vec![0];
    t.heap = TableRef::DIVIDED;
    t
}

fn int(v: i32) -> Expr {
    Expr::Literal {
        value: Datum::Int4(v),
        ty: SqlType::INT4,
    }
}

fn param() -> Expr {
    Expr::Param {
        index: 1,
        ty: SqlType::INT4,
    }
}

fn is(c: usize, e: Expr) -> Expr {
    Expr::Column(c).binary(BinaryOp::Eq, e)
}

fn scan(filter: Expr) -> PhysicalPlan {
    PhysicalPlan::SeqScan {
        table: divided(),
        projection: vec![0],
        filter: Some(filter),
    }
}

fn index() -> IndexRef {
    IndexRef {
        id: 9,
        name: "t_b_a".into(),
        columns: vec![2, 1],
        unique: false,
    }
}

fn range(lo: Vec<Expr>, hi: Vec<Expr>, filter: Option<Expr>) -> PhysicalPlan {
    let end = |values| {
        Some(KeyBound {
            values,
            inclusive: true,
        })
    };
    PhysicalPlan::IndexScan {
        table: divided(),
        index: index(),
        lo: end(lo),
        hi: end(hi),
        not_null: false,
        backward: false,
        ordered: true,
        projection: vec![0],
        filter,
    }
}

fn probe(b: Expr, a: KeyPart) -> PhysicalPlan {
    PhysicalPlan::IndexProbe {
        table: divided(),
        index: index(),
        key: vec![KeyPart::One(b), a],
        backward: false,
        ordered: true,
        projection: vec![0],
        filter: None,
    }
}

/// How many rows `plan` gives, the pins that it asks with, and what it reads.
fn run(plan: &PhysicalPlan) -> (usize, Vec<Pin>, Vec<(u64, u64)>) {
    let t = divided();
    let rows = |of: &dyn Fn(i32) -> bool| {
        let row = |i| [i, i % 3, i % 4].map(Datum::Int4).to_vec();
        (0..24).filter(|i| of(*i)).map(row).collect::<Vec<_>>()
    };
    let mut source = MemSource::new();
    source.insert(&whole(&t), &rows(&|_| true)).unwrap();
    let part = TableRef {
        id: PART,
        ..whole(&t)
    };
    source.insert(&part, &rows(&|i| i % 3 == 1)).unwrap();
    let source = Source {
        source,
        asked: Mutex::default(),
        read: Mutex::default(),
    };
    let params = [Datum::Int4(1)];
    let cx = Context {
        env: Env {
            params: &params,
            ..Env::default()
        },
        source: &source,
        interrupt: None,
    };
    let mut op = build(plan, &MemoryBudget::new(1 << 20)).unwrap();
    let rows = collect(op.as_mut(), &cx).unwrap().len();
    let (asked, read) = (source.asked.into_inner(), source.read.into_inner());
    (rows, asked.unwrap(), read.unwrap())
}

#[test]
fn a_scan_reads_the_partition_that_its_conditions_tell() {
    let one = |c| (c, Datum::Int4(1));
    let from_one = Expr::Column(2).binary(BinaryOp::Gt, int(0));
    let null = Expr::Unary {
        op: UnaryOp::IsNull,
        arg: Box::new(Expr::Column(1)),
    };
    let fails = int(1).binary(BinaryOp::Div, int(0));
    let whole = divided().id;
    let all = |b| vec![b, int(1)];
    for (what, plan, rows, pins, read) in [
        ("=", scan(is(1, int(1))), 8, vec![one(1)], (PART, 0)),
        ("= $1", scan(is(1, param())), 8, vec![one(1)], (PART, 0)),
        (
            "and",
            scan(Expr::And(vec![from_one.clone(), is(1, int(1))])),
            6,
            vec![one(1)],
            (PART, 0),
        ),
        ("null", scan(null), 0, vec![(1, Datum::Null)], (PART, 0)),
        // Nothing that is said of `a` alone.
        (
            "or",
            scan(Expr::Or(vec![is(1, int(1)), is(2, int(1))])),
            12,
            vec![],
            (whole, 0),
        ),
        ("b", scan(is(2, int(1))), 6, vec![one(2)], (whole, 0)),
        (">", scan(from_one), 18, vec![], (whole, 0)),
        (
            "of a row",
            scan(is(1, Expr::Column(2))),
            6,
            vec![],
            (whole, 0),
        ),
        (
            "a range",
            range(all(int(1)), all(int(1)), None),
            2,
            vec![one(2), one(1)],
            (PART, 10),
        ),
        (
            "ends that differ",
            range(all(int(0)), all(int(1)), None),
            8,
            vec![],
            (whole, 9),
        ),
        (
            "a range beside it",
            range(vec![int(0)], vec![int(1)], Some(is(1, param()))),
            4,
            vec![one(1)],
            (PART, 10),
        ),
        (
            "keys",
            probe(int(1), KeyPart::One(param())),
            2,
            vec![one(2), one(1)],
            (PART, 10),
        ),
        (
            "several keys",
            probe(int(1), KeyPart::List(vec![int(0), int(1)])),
            4,
            vec![one(2)],
            (whole, 9),
        ),
    ] {
        assert_eq!(run(&plan), (rows, pins, vec![read]), "{what}");
    }
    // What fails says so where it is tested, not where the partition is looked for.
    let mut empty = MemSource::new();
    empty.insert(&divided(), &[]).unwrap();
    let cx = Context {
        env: Env::default(),
        source: &empty,
        interrupt: None,
    };
    let mut op = build(&scan(is(1, fails)), &MemoryBudget::new(1 << 20)).unwrap();
    assert!(collect(op.as_mut(), &cx).unwrap().is_empty());
}

#[test]
fn a_query_tells_what_its_one_scan_holds() {
    let id = divided().id;
    let query = |root| Query {
        init: Vec::new(),
        root,
    };
    let param = |n: usize| (n == 1).then_some(Datum::Int4(5));
    let one = query(scan(is(1, self::param())));
    assert_eq!(one.pins(id, param), Some(vec![(1, Datum::Int4(5))]));
    assert_eq!(one.pins(id, |_| None), Some(vec![]));
    assert_eq!(one.pins(id + 1, param), None);
    let get = query(PhysicalPlan::PkGet {
        table: divided(),
        key: vec![int(3)],
        projection: vec![0],
        filter: Some(is(1, int(4))),
    });
    let both = vec![(0, Datum::Int4(3)), (1, Datum::Int4(4))];
    assert_eq!(get.pins(id, param), Some(both));
    // Of two scans nobody knows whose rows are meant.
    let twice = query(PhysicalPlan::Append {
        schema: one.root.schema().unwrap(),
        inputs: vec![scan(is(1, int(1))), scan(is(1, int(1)))],
    });
    assert_eq!(twice.pins(id, param), None);
}
