//! Stored bytes that this code did not write, and a database at its end, are refused.

mod session;

use std::sync::Arc;

use pscale_catalog::{Database, entry, key};
use pscale_exec::types::{Datum, Field, SqlType, TypeKind};
use pscale_txn::Isolation::ReadCommitted;
use session::common::{self, run};
use session::{Session, code, fresh};

#[test]
fn a_catalog_of_another_format_or_without_ids_is_refused() {
    run(async {
        let (store, db) = fresh().await;
        let put = async |table: u32, row: Vec<Datum>, kinds: &[TypeKind]| {
            let mut key = Vec::new();
            key::begin(&mut key, db.id(), table, 0);
            key::push(&mut key, &row[0]).unwrap();
            let fields: Vec<_> = kinds
                .iter()
                .map(|k| Field::new("", SqlType::of(*k), true))
                .collect();
            let mut value = Vec::new();
            pscale_exec::row::encode(&row, &fields, &mut value).unwrap();
            let t = common::begin(&store, ReadCommitted);
            t.write(&key, Some(&value)).unwrap();
            t.commit().await.unwrap();
        };
        let open = async || Database::open(store.clone(), db.id()).await;
        use TypeKind::{Bool, Int4, Int8, Text};
        let dropped = [Int8, Bool, Text, Text, Int4, Int8, Text, Text];
        let marked = |id: u32| {
            let mut row = vec![Datum::Null; 8];
            (row[0], row[1]) = (Datum::Int8(id.into()), Datum::Bool(true));
            row
        };
        put(2, marked(u32::MAX - 1), &dropped).await;
        let last = Arc::new(open().await.unwrap());
        let mut s = Session::new(&last, ReadCommitted);
        assert_eq!(code(s.ddl("create table t (a int)").await).0, "54000");
        drop(s);
        put(2, marked(u32::MAX), &dropped).await;
        assert_eq!(code(open().await.map(|_| vec![])).0, "54000");
        put(5, vec![Datum::Int4(1), Datum::Int4(2)], &[Int4, Int4]).await;
        let e = code(open().await.map(|_| vec![]));
        assert_eq!(e.0, "XX001");
        assert_eq!(e.1, "catalog format 2 is not supported");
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
        entry::row_of_entry(&mut out, &entry, &[0, a, b]).is_ok()
    };
    assert!(of(2) && of(0));
    assert!(!of(3) && !of(18) && !of(19));
}
