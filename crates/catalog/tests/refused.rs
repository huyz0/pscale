//! Stored bytes that this code did not write, and a database at its end, are refused.

mod session;

use std::sync::Arc;

use pscale_catalog::{Database, entry, key};
use pscale_exec::types::{Datum, Field, SqlType, TypeKind};
use pscale_store::Store;
use pscale_txn::Isolation::ReadCommitted;
use session::common::{self, run};
use session::{Session, code, define, fresh};

use TypeKind::{Bool, Int4, Int8, Text};

/// The columns of the stored tables, columns and indexes.
const TABLE: [TypeKind; 8] = [Int8, Bool, Text, Text, Int4, Int8, Text, Text];
const COLUMN: [TypeKind; 7] = [Int8, Int4, Text, Int8, Int4, Bool, Text];
const INDEX: [TypeKind; 6] = [Int8, Int8, Text, Bool, Bool, Text];

/// Writes `row`, whose first `keys` columns are its key, or removes it.
async fn put(
    store: &Store,
    db: u64,
    (table, keys): (u32, usize),
    row: &[Datum],
    kinds: Option<&[TypeKind]>,
) {
    let mut key = Vec::new();
    key::begin(&mut key, db, table, 0);
    for v in &row[..keys] {
        key::push(&mut key, v).unwrap();
    }
    let value = kinds.map(|kinds| {
        let fields: Vec<_> = kinds
            .iter()
            .map(|k| Field::new("", SqlType::of(*k), true))
            .collect();
        let mut value = Vec::new();
        pscale_exec::row::encode(row, &fields, &mut value).unwrap();
        value
    });
    let t = common::begin(store, ReadCommitted);
    t.write(&key, value.as_deref()).unwrap();
    t.commit().await.unwrap();
}

/// The parts of a catalog must agree: a table has the columns it says, and no column or index
/// is without its table.
#[test]
fn a_catalog_whose_parts_disagree_is_refused() {
    run(async {
        let (store, db) = fresh().await;
        define(&db, &["create table t (a int, b int)"]).await;
        // A new handle has read nothing yet.
        let read = async || {
            let db = Arc::new(Database::open(store.clone(), db.id()).await.unwrap());
            let mut s = Session::new(&db, ReadCommitted);
            s.txn.statement().unwrap();
            let view = s.txn.view().unwrap();
            let c = s.catalog.at(&db, &s.txn, view, false).await;
            c.err().map(|e| code(Err(e)).0)
        };
        let id = Datum::Int8(16_384);
        let text = |s: &str| Datum::Text(s.into());
        // The hidden row id is the third column and the key.
        let table = |width, key_id, key| {
            let (id, no) = (id.clone(), Datum::Bool(false));
            let (schema, name) = (text("public"), text("t"));
            let (width, key) = (Datum::Int4(width), text(key));
            [id, no, schema, name, width, key_id, Datum::Null, key]
        };
        let named = Datum::Int8(16_385);
        for (width, id, key) in [
            (4, Datum::Null, "2"),
            (3, named, "2"),
            (3, Datum::Null, "3"),
        ] {
            put(
                &store,
                db.id(),
                (2, 1),
                &table(width, id, key),
                Some(&TABLE),
            )
            .await;
            assert_eq!(read().await.as_deref(), Some("XX001"), "{width}");
        }
        put(
            &store,
            db.id(),
            (2, 1),
            &table(3, Datum::Null, "2"),
            Some(&TABLE),
        )
        .await;
        assert_eq!(read().await, None, "as it was defined");
        let of = Datum::Int8(20_000);
        let (yes, name) = (Datum::Bool(true), text("x"));
        let (first, int4) = (Datum::Int4(0), Datum::Int8(23));
        let typmod = Datum::Int4(-1);
        let column = [
            of.clone(),
            first,
            name.clone(),
            int4,
            typmod,
            yes.clone(),
            Datum::Null,
        ];
        put(&store, db.id(), (3, 2), &column, Some(&COLUMN)).await;
        assert_eq!(
            read().await.as_deref(),
            Some("XX001"),
            "a column of no table"
        );
        put(&store, db.id(), (3, 2), &column, None).await;
        assert_eq!(read().await, None);
        let index = [of, Datum::Int8(20_001), name, yes.clone(), yes, text("0")];
        put(&store, db.id(), (4, 2), &index, Some(&INDEX)).await;
        assert_eq!(
            read().await.as_deref(),
            Some("XX001"),
            "an index of no table"
        );
        put(&store, db.id(), (4, 2), &index, None).await;
        let moved = [16_384, 20_001, 1 << 30].map(Datum::Int8);
        put(&store, db.id(), (30, 2), &moved, Some(&[Int8; 3])).await;
        assert_eq!(
            read().await.as_deref(),
            Some("XX001"),
            "the entries of no index"
        );
        // One table alone may be read as another drops an index of it.
        let mut s = Session::new(&db, ReadCommitted);
        s.ddl("comment on column t.a is 'one'").await.unwrap();
    });
}

#[test]
fn a_catalog_of_another_format_or_without_ids_is_refused() {
    run(async {
        let (store, db) = fresh().await;
        let open = async || Database::open(store.clone(), db.id()).await;
        let dropped = async |row: Vec<Datum>| {
            put(&store, db.id(), (2, 1), &row, Some(&TABLE)).await;
        };
        let marked = |id: u32| {
            let mut row = vec![Datum::Null; 8];
            (row[0], row[1]) = (Datum::Int8(id.into()), Datum::Bool(true));
            row
        };
        define(&db, &["create table t (a int primary key)"]).await;
        let (made, anew) = (
            "create table u (a int)",
            "alter table t alter a type bigint",
        );
        // The last id, the last number for what is written anew, and one that is neither.
        for (taken, refused) in [
            ((1 << 30) - 1, [true, false]),
            ((1 << 31) - 1, [true, true]),
            (u32::MAX, [true, true]),
        ] {
            dropped(marked(taken)).await;
            let last = Arc::new(open().await.unwrap());
            for (sql, refused) in [made, anew].into_iter().zip(refused) {
                let mut s = Session::new(&last, ReadCommitted);
                match s.ddl(sql).await {
                    Ok(_) => assert!(!refused, "{sql} after {taken}"),
                    Err(e) => assert!(refused && code(Err(e)).0 == "54000", "{sql} after {taken}"),
                }
                s.undo();
            }
        }
        let format = [Datum::Int4(1), Datum::Int4(5)];
        put(&store, db.id(), (5, 1), &format, Some(&[Int4, Int4])).await;
        let e = code(open().await.map(|_| vec![]));
        assert_eq!(e.0, "XX001");
        assert_eq!(e.1, "catalog format 5 is not supported");
    });
}

/// Each column fits; the entry has the row's key too.
#[test]
fn an_index_entry_past_the_limit_is_refused() {
    run(async {
        let (_, db) = fresh().await;
        define(
            &db,
            &[
                "create table t (a text primary key, b text)",
                "create index i on t (b)",
            ],
        )
        .await;
        let c = Session::new(&db, ReadCommitted).catalog().await;
        let t = c.find("public", "t").unwrap();
        let entry = |a: usize, b: usize| {
            let row = [a, b].map(|n| Datum::Text("x".repeat(n).into()));
            let (mut own, mut k, mut v) = (Vec::new(), Vec::new(), Vec::new());
            entry::row_key(&mut own, db.id(), &t.rows, &row).unwrap();
            entry::index_entry(&mut k, &mut v, db.id(), &t.rows, &t.indexes[0], &row, &own)
        };
        assert!(!entry(4000, 4000).unwrap());
        assert_eq!(entry(4100, 4100).unwrap_err().state.code(), "54000");
    });
}

#[test]
fn a_corrupt_index_entry_is_refused() {
    let mut entry = Vec::new();
    key::begin(&mut entry, 1, 2, 3);
    entry.extend_from_slice(b"ab");
    let mut out = Vec::new();
    let mut of = |tail: u16| {
        let [a, b] = tail.to_le_bytes();
        entry::row_of_entry(&mut out, 0, &entry, &[0, a, b]).is_ok()
    };
    assert!(of(2) && of(0));
    assert!(!of(3) && !of(18) && !of(19));
}
