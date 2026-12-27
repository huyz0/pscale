//! What is said between nodes, however it is cut up.

use std::sync::Arc;

use bytes::Bytes;
use pscale_catalog::{Part, Snapshot};
use pscale_exec::batch::{Batch, Column};
use pscale_exec::divide::Share;
use pscale_exec::plan::{PhysicalPlan, TableRef, code};
use pscale_exec::types::{Datum, Field, SqlType, TypeKind};
use pscale_exec::{ExecError, SqlState};
use pscale_sql::{Division, IndexDef};

use super::said::{self, Came, How, Item, Known};

fn schema() -> Vec<Field> {
    let field = |kind| Field::new("c", SqlType::of(kind), true);
    vec![field(TypeKind::Int4), field(TypeKind::Text)]
}

fn batch(from: i32, rows: i32) -> Batch {
    let row = |i| {
        vec![
            Datum::Int4(i),
            Datum::Text("x".repeat(i as usize % 9).into()),
        ]
    };
    let rows: Vec<Vec<Datum>> = (from..from + rows).map(row).collect();
    let mut columns = Vec::new();
    for (i, f) in schema().iter().enumerate() {
        let values: Vec<Datum> = rows.iter().map(|r| r[i].clone()).collect();
        columns.push(Column::from_datums(f.ty, &values).unwrap());
    }
    Batch::new(columns, rows.len())
}

fn failed() -> ExecError {
    ExecError {
        detail: Some("a detail".into()),
        context: Some("in a function".into()),
        ..ExecError::new(SqlState::DivisionByZero, "division by zero")
    }
}

/// All rows of `came` that are whole, and the error behind them.
fn rows(came: &mut Came, out: &mut Vec<Vec<Datum>>) -> Option<ExecError> {
    loop {
        match came.take(&schema())? {
            Item::Rows(b) => out.extend((0..b.rows()).map(|i| b.row(i))),
            Item::Failed(e) => return Some(e),
            Item::Damaged => panic!("damaged"),
        }
    }
}

#[test]
fn rows_and_errors_are_read_however_they_are_cut() {
    let (mut said, mut want) = (Vec::new(), Vec::new());
    for (from, n) in [(0, 3), (3, 1), (4, 40), (44, 2)] {
        let b = batch(from, n);
        want.extend((0..b.rows()).map(|i| b.row(i)));
        said::put_rows(&b, &mut said);
    }
    said::put_error(&failed(), &mut said);
    for size in (1..60).chain([said.len() - 1, said.len()]) {
        let (mut came, mut got, mut error) = (Came::default(), Vec::new(), None);
        for chunk in said.chunks(size) {
            assert_eq!(error, None);
            assert!(came.bytes() <= 2 * said.len());
            came.add(Bytes::copy_from_slice(chunk));
            error = rows(&mut came, &mut got);
        }
        assert_eq!(got, want, "by {size}");
        assert_eq!(error, Some(failed()));
        assert!(came.is_done());
    }
    let mut came = Came::default();
    came.add(Bytes::copy_from_slice(&said[..20]));
    assert!(!came.is_done());
}

#[test]
fn damaged_rows_are_known_for_that() {
    let mut said = Vec::new();
    said::put_rows(&batch(0, 5), &mut said);
    let longer = {
        let mut s = said.clone();
        s[0] += 1;
        s.push(0);
        s
    };
    let kind = {
        let mut s = said.clone();
        s[4] = 9;
        s
    };
    for said in [longer, kind, vec![0; 6]] {
        let mut came = Came::default();
        came.add(said.into());
        assert!(matches!(came.take(&schema()), Some(Item::Damaged)));
    }
}

fn reference(id: u64, heap: u32) -> TableRef {
    TableRef {
        id,
        name: String::new(),
        alias: None,
        columns: vec![Field::new("", SqlType::of(TypeKind::Int4), false)],
        primary_key: vec![0],
        short: None,
        heap,
        scan: 0,
    }
}

/// What is said of an index: where its entries are.
fn index(id: u32, moved: u32) -> IndexDef {
    IndexDef {
        id,
        name: String::new(),
        columns: Vec::new(),
        classes: Vec::new(),
        unique: false,
        moved,
    }
}

/// A node hears of the partitions that it leads, and of the others which rows they have.
#[test]
fn a_node_is_told_of_the_tables_and_of_its_partitions() {
    let share = |remainder| Share {
        modulus: 3,
        remainder,
    };
    let parts = (0..3).map(|r| (share(r), 11 + r)).collect();
    let by = Arc::new(Division::new(vec![0], parts));
    let part = |r: u32| {
        let part = Part {
            parent: 10,
            share: share(r),
            indexes: vec![(5, 50 + r)],
        };
        let mut t = said::table(
            reference(u64::from(11 + r), r),
            vec![index(50 + r, 70 * r)],
            None,
            Some(part),
        )
        .unwrap();
        t.group = u64::from(1 + r % 2);
        t
    };
    let divided = said::table(
        reference(10, TableRef::DIVIDED),
        Vec::new(),
        Some(Arc::clone(&by)),
        None,
    );
    let divided = divided.unwrap();
    let copied = said::table(
        reference(20, 4),
        vec![index(21, 9), index(22, 0)],
        None,
        None,
    )
    .unwrap();
    let catalog = Snapshot::of(7, (0..3).map(part));
    let how = How {
        memory: 1 << 20,
        helpers: 3,
        covered: true,
        serializable: false,
    };
    let plan = PhysicalPlan::SeqScan {
        table: reference(10, TableRef::DIVIDED),
        projection: vec![0],
        filter: None,
    };
    let known = [Known::Divided(&divided, &by), Known::Whole(&copied)];
    let mut said = said::begin(how, &known, 1, &catalog);
    let tables = said.len();
    assert!(code::encode(&plan, &code::Unknown, &mut said));
    let told = said::read(&said).unwrap();
    assert_eq!((told.how, &told.plan), (how, &plan));
    let table = told.catalog.by_id(10).unwrap();
    assert_eq!(table.def.divided.as_deref(), Some(&*by));
    let got = told.catalog.by_id(20).unwrap();
    assert_eq!((&got.rows, &got.indexes), (&copied.rows, &copied.indexes));
    for r in 0..3 {
        let got = told.catalog.by_id(11 + r);
        let want = catalog.by_id(11 + r).filter(|t| t.group == 1);
        assert_eq!(got.map(|t| &t.rows), want.map(|t| &t.rows), "{r}");
        assert_eq!(got.map(|t| &t.part), want.map(|t| &t.part), "{r}");
        assert_eq!(got.map(|t| &t.indexes), want.map(|t| &t.indexes), "{r}");
    }
    for end in 0..said.len() {
        assert!(said::read(&said[..end]).is_none(), "{end} of {tables}");
        // AC-120: another byte is refused, or tells of something else.
        for with in [0x01, 0x80, 0xff] {
            let mut other = said.clone();
            other[end] ^= with;
            if let Some(told) = said::read(&other) {
                assert!(told.how != how || told.plan != plan || end < tables);
            }
            other.insert(end, with);
            let _ = said::read(&other);
        }
    }
}
