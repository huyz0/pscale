//! What `TRUNCATE` does to the rows and to the stored tables.

mod session;

use std::sync::Arc;

use pscale_catalog::{Database, Table, key};
use pscale_exec::row::encode;
use pscale_exec::types::{Datum, Field, SqlType, TypeKind};
use pscale_sql::Catalog as _;
use pscale_txn::Isolation::{ReadCommitted, RepeatableRead};
use session::common::run;
use session::{Session, code, define, fresh, through};

/// Rows `from..to` in one transaction.
async fn fill(db: &Arc<Database>, from: i32, to: i32) {
    let mut s = Session::new(db, ReadCommitted);
    for i in from..to {
        s.insert("t", &[Datum::Int4(i), Datum::Int4(-i)]).await;
    }
    s.commit().await;
}

/// The table, the catalog's version, and how many rows and how many entries of its index there are.
async fn look(db: &Arc<Database>) -> (Arc<Table>, u64, usize, usize) {
    let mut s = Session::new(db, ReadCommitted);
    let seen = s.catalog().await;
    let t = Arc::clone(seen.find("public", "t").unwrap());
    let rows = through(&s, t.def.id, t.def.heap, db.home()).await.len();
    let entries = through(&s, t.def.id, t.indexes[0].stored_under(), db.home()).await;
    (t, seen.version(), rows, entries.len())
}

/// Whether the catalog says that it has format 4, which older versions refuse.
async fn has_moved(db: &Arc<Database>) -> bool {
    let s = Session::new(db, ReadCommitted);
    let (mut k, mut want) = (Vec::new(), Vec::new());
    key::begin(&mut k, db.id(), 5, 0);
    key::push(&mut k, &Datum::Int4(1)).unwrap();
    let int = || Field::new("", SqlType::of(TypeKind::Int4), true);
    encode(
        &[Datum::Int4(1), Datum::Int4(4)],
        &[int(), int()],
        &mut want,
    )
    .unwrap();
    let at = s.txn.at(db.home()).await.unwrap();
    let is = |v: Option<&[u8]>| v == Some(&want[..]);
    at.read(s.txn.view().unwrap(), &k, is).await.unwrap()
}

#[test]
fn few_rows_are_deleted_and_many_are_left_behind() {
    run(async {
        let (_, db) = fresh().await;
        define(&db, &["create table t (a int primary key, b int unique)"]).await;
        // With the entry of each, a thousand are still few.
        fill(&db, 0, 500).await;
        let (was, version, rows, entries) = look(&db).await;
        assert_eq!((rows, entries), (500, 500));
        define(&db, &["truncate t"]).await;
        let (now, after, rows, entries) = look(&db).await;
        assert_eq!((rows, entries), (0, 0));
        assert_eq!(after, version, "every plan stays as it is");
        assert_eq!((now.def.heap, now.indexes[0].id), (0, was.indexes[0].id));
        assert!(!has_moved(&db).await);
        fill(&db, 0, 501).await;
        define(&db, &["truncate t"]).await;
        let (now, after, rows, entries) = look(&db).await;
        assert_eq!((rows, entries), (0, 0));
        assert!(after > version);
        assert!(now.def.heap > 0 && now.indexes[0].moved > 0);
        assert!(has_moved(&db).await);
        // No later change makes it one that an older version reads.
        define(&db, &["create table p (a int) partition by hash (a)"]).await;
        assert!(has_moved(&db).await);
        // As a Postgres index keeps its OID and gets another file.
        assert_eq!(now.indexes[0].id, was.indexes[0].id);
        assert_eq!(now.def.id, was.def.id);
        assert_eq!(now.unique_constraints, was.unique_constraints);
    });
}

/// The number that rows or entries lie under from a `TRUNCATE` on is no other's, also once the database
/// was opened again.
#[test]
fn no_number_is_given_again() {
    run(async {
        let (store, mut db) = fresh().await;
        define(&db, &["create table t (a int primary key, b int unique)"]).await;
        let mut last = 0;
        for _ in 0..3 {
            fill(&db, 0, 600).await;
            define(&db, &["truncate t"]).await;
            let (t, _, rows, entries) = look(&db).await;
            assert_eq!((rows, entries), (0, 0));
            let (low, high) = (t.def.heap, t.indexes[0].stored_under());
            assert!(low.min(high) > last, "{low}, {high} after {last}");
            last = low.max(high);
            db = Arc::new(Database::open(store.clone(), db.id()).await.unwrap());
        }
        // Nor is that of an index which is gone.
        define(&db, &["alter table t drop constraint t_b_key"]).await;
        db = Arc::new(Database::open(store.clone(), db.id()).await.unwrap());
        define(&db, &["alter table t alter a type bigint"]).await;
        let mut s = Session::new(&db, ReadCommitted);
        let heap = s.catalog().await.find("public", "t").unwrap().def.heap;
        assert!(heap > last, "{heap} after {last}");
    });
}

/// A snapshot from before sees the few rows that were deleted, and is refused those that lie elsewhere.
#[test]
fn an_older_snapshot_is_never_shown_an_empty_table() {
    run(async {
        for (rows, seen) in [(20, true), (600, false)] {
            let (_, db) = fresh().await;
            define(&db, &["create table t (a int primary key, b int unique)"]).await;
            fill(&db, 0, rows).await;
            let mut old = Session::new(&db, RepeatableRead);
            old.txn.view().unwrap();
            define(&db, &["truncate t"]).await;
            let t = Arc::clone(old.catalog().await.find("public", "t").unwrap());
            match t.rows.stored_under() {
                Ok(heap) => {
                    assert!(seen);
                    let there = through(&old, t.def.id, heap, db.home()).await;
                    assert_eq!(there.len(), 20);
                }
                Err(e) => assert!(!seen && e.state.code() == "40001", "{e:?}"),
            }
        }
    });
}

#[test]
fn a_table_that_is_referred_to_goes_with_those_that_refer() {
    run(async {
        let (_, db) = fresh().await;
        define(
            &db,
            &[
                "create table a (id int primary key)",
                "create table b (id int primary key, a int references a)",
                "create table c (id int primary key, b int references b)",
            ],
        )
        .await;
        let mut s = Session::new(&db, ReadCommitted);
        let (state, e) = code(s.ddl("truncate a").await);
        assert_eq!(state, "0A000", "{e}");
        let told = s.ddl("truncate a cascade").await.unwrap();
        let told: Vec<&str> = told.iter().map(|n| &*n.message).collect();
        assert_eq!(
            told,
            [
                "truncate cascades to table \"b\"",
                "truncate cascades to table \"c\""
            ]
        );
        assert!(s.ddl("truncate c, b, a").await.unwrap().is_empty());
    });
}

/// One that waited for the other to raise the format does not lower it again.
#[test]
fn the_format_only_rises() {
    run(async {
        let (_, db) = fresh().await;
        define(&db, &["create table t (a int primary key, b int unique)"]).await;
        fill(&db, 0, 600).await;
        let mut first = Session::new(&db, ReadCommitted);
        first.ddl("truncate t").await.unwrap();
        let mut second = Session::new(&db, ReadCommitted);
        let (answer, ()) = tokio::join!(
            second.ddl("create table p (a int) partition by hash (a)"),
            async move {
                tokio::task::yield_now().await;
                first.commit().await;
            }
        );
        answer.unwrap();
        second.commit().await;
        assert!(has_moved(&db).await);
    });
}
