//! Definitions over a store: what each session sees of them, and when.

mod session;

use std::sync::Arc;

use pscale_catalog::{Database, Directory, Error, Snapshot, key};
use pscale_exec::types::Datum;
use pscale_sql::Catalog;
use pscale_txn::Isolation::{ReadCommitted, RepeatableRead};
use session::common::{self, Disk, open, poll, run};
use session::{Session, code, define, fresh, through};

#[test]
fn a_table_is_read_back_as_defined() {
    run(async {
        let (_, db) = fresh().await;
        define(
            &db,
            &[
                "create table t (a int not null, b varchar(9) default 'x', c numeric(5,2), primary key (c, a), unique (b), constraint k unique (a, b))",
                "create table u (a int)",
                "create index on t (c, b)",
            ],
        )
        .await;
        let mut s = Session::new(&db, ReadCommitted);
        let c = s.catalog().await;
        let t = c.find("public", "t").unwrap();
        assert_eq!(t.def.primary_key, Some(vec![2, 0]));
        assert_eq!(t.primary_key_name.as_deref(), Some("t_pkey"));
        assert!(!t.has_row_id());
        let shape: Vec<_> = t
            .def
            .columns
            .iter()
            .map(|c| {
                (
                    &*c.name,
                    c.ty.oid,
                    c.ty.typmod,
                    c.not_null,
                    c.default.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            shape,
            [
                ("a", 23, -1, true, None),
                ("b", 1043, 13, false, Some("'x'")),
                ("c", 1700, 327_686, true, None),
            ]
        );
        let indexes: Vec<_> = t
            .indexes
            .iter()
            .map(|i| (&*i.name, &*i.columns, i.unique))
            .collect();
        assert_eq!(
            indexes,
            [
                ("t_b_key", &[1][..], true),
                ("k", &[0, 1], true),
                ("t_c_b_idx", &[2, 1], false),
            ]
        );
        assert_eq!(t.def.indexes, t.indexes);
        // Without a primary key the hidden row id is the key.
        let u = c.find("public", "u").unwrap();
        assert!(u.has_row_id() && u.def.columns[1].is_hidden());
        assert_eq!(u.def.primary_key, Some(vec![1]));
        assert_eq!(c.tables().count(), 2);
        assert!(c.schema_exists("public") && !c.schema_exists("nope"));
        // Unchanged, it is the same one.
        assert!(Arc::ptr_eq(&c, &s.catalog().await));
        assert!(Arc::ptr_eq(
            &c,
            &Session::new(&db, RepeatableRead).catalog().await
        ));
    });
}

#[test]
fn a_block_sees_its_own_definitions_and_others_do_not() {
    run(async {
        let (_, db) = fresh().await;
        let (mut a, mut b) = (
            Session::new(&db, ReadCommitted),
            Session::new(&db, ReadCommitted),
        );
        let before = b.catalog().await;
        assert!(!a.catalog.is_private());
        a.ddl("create table t (a int primary key)").await.unwrap();
        assert!(a.catalog.is_private());
        let mine = a.catalog().await;
        // The first id of all is the first that Postgres gives a user's table.
        assert_eq!(mine.find("public", "t").unwrap().def.id, 16_384);
        assert!(Arc::ptr_eq(&mine, &a.catalog().await), "made once");
        assert!(b.catalog().await.find("public", "t").is_none());
        // Another commit reaches a private catalog too.
        define(&db, &["create table other (a int)"]).await;
        assert!(a.catalog().await.find("public", "other").is_some());
        let sp = a.txn.savepoint().unwrap();
        a.ddl("drop table t").await.unwrap();
        assert!(a.catalog().await.find("public", "t").is_none());
        a.txn.rollback_to(sp).unwrap();
        a.catalog.changed();
        assert!(a.catalog().await.find("public", "t").is_some());
        a.commit().await;
        let after = b.catalog().await;
        assert!(after.find("public", "t").is_some());
        assert!(before.version() < after.version() && after.version() < mine.version());
        // A rolled back definition leaves nothing, not even its name.
        let mut c = Session::new(&db, ReadCommitted);
        c.ddl("create table gone (a int primary key)")
            .await
            .unwrap();
        drop(c);
        assert!(Arc::ptr_eq(&after, &b.catalog().await));
        define(&db, &["create table public.gone (b int)"]).await;
        assert!(b.catalog().await.find("public", "gone").is_some());
        define(&db, &["drop table gone"]).await;
        assert!(b.catalog().await.find("public", "gone").is_none());
    });
}

#[test]
fn ids_are_never_given_twice() {
    run(async {
        let disk = Disk::default();
        let top = |c: &Snapshot| {
            c.tables()
                .flat_map(|t| {
                    t.indexes
                        .iter()
                        .map(|i| i.id)
                        .chain([t.def.id])
                        .chain(t.primary_key_id)
                })
                .max()
                .unwrap()
        };
        let last = {
            let store = open(&disk);
            let dir = Directory::open(store.clone()).await.unwrap();
            let home = dir.create("d", false, |_| 1).await.unwrap();
            let db = Arc::new(Database::open(store, home.id).await.unwrap());
            define(
                &db,
                &[
                    "create table t (a int unique, b int)",
                    "create index i on t (b)",
                    // Its key has the last id of all.
                    "create table p (a int primary key)",
                ],
            )
            .await;
            let last = top(&*Session::new(&db, ReadCommitted).catalog().await);
            define(
                &db,
                &[
                    "drop table t",
                    "drop table p",
                    "create table k (a int primary key)",
                ],
            )
            .await;
            assert!(top(&*Session::new(&db, ReadCommitted).catalog().await) > last);
            top(&*Session::new(&db, ReadCommitted).catalog().await)
        };
        // After a restart the dropped ids still count.
        let store = open(&disk);
        let dir = Directory::open(store.clone()).await.unwrap();
        let d = dir.find("d").await.unwrap().unwrap();
        assert_eq!(d.group, 1);
        let db = Arc::new(Database::open(store.clone(), d.id).await.unwrap());
        define(&db, &["create table u (a int)"]).await;
        let mut s = Session::new(&db, ReadCommitted);
        let c = s.catalog().await;
        assert!(c.find("public", "u").unwrap().def.id > last);
        assert!(c.find("public", "t").is_none());
        // Databases too, and one database does not see another's tables.
        let e = dir.create("e", false, |id| id + 7).await.unwrap();
        assert_eq!(dir.find("e").await.unwrap(), Some(e));
        assert_eq!(e.group, e.id + 7);
        let g = dir.create("g", false, |_| 2).await.unwrap();
        // The directory has the first id for itself.
        assert!(d.id > 1 && e.id > d.id && g.id > e.id);
        let e = Arc::new(Database::open(store, e.id).await.unwrap());
        assert_eq!(
            Session::new(&e, ReadCommitted)
                .catalog()
                .await
                .tables()
                .count(),
            0
        );
        assert!(dir.find("f").await.unwrap().is_none());
        let again = dir.create("d", false, |_| 1).await.unwrap_err().to_string();
        assert_eq!(again, "42P04: database \"d\" already exists");
    });
}

#[test]
fn an_index_is_built_from_what_committed_not_from_the_snapshot() {
    run(async {
        let (_, db) = fresh().await;
        define(&db, &["create table t (a int primary key, b int)"]).await;
        let row = |a, b| [Datum::Int4(a), Datum::Int4(b)];
        let mut old = Session::new(&db, RepeatableRead);
        let t = old.catalog().await.find("public", "t").unwrap().def.id;
        let mut w = Session::new(&db, ReadCommitted);
        w.insert("t", &row(1, 10)).await;
        // The definition waits for the writer, whose row its own snapshot does not have.
        let mut d = Session::new(&db, RepeatableRead);
        d.txn.view().unwrap();
        let mut built: common::Pinned<_> = Box::pin(async move {
            d.ddl("create index i on t (b)").await.unwrap();
            d
        });
        assert!(poll(&mut built).is_none());
        w.commit().await;
        let mut d = built.await;
        d.insert("t", &row(2, 5)).await;
        // Its maker's snapshot is older than the row: kept up to date, but not for its plans.
        let c = d.catalog().await;
        let full = c.by_id(t).unwrap();
        assert_eq!((full.def.indexes.len(), full.indexes.len()), (0, 1));
        let index = full.indexes[0].id;
        d.commit().await;
        // The same for a snapshot taken before the commit; one after it uses the index.
        let c = old.catalog().await;
        let full = c.by_id(t).unwrap();
        assert_eq!((full.def.indexes.len(), full.indexes.len()), (0, 1));
        assert!(Arc::ptr_eq(&c, &old.catalog().await));
        // Plans are kept by version: a catalog that hides an index is not the one that does not.
        let newest = Session::new(&db, ReadCommitted).catalog().await.version();
        assert!(c.version() > newest, "no commit has such a version");
        let mut new = Session::new(&db, RepeatableRead);
        assert_eq!(new.catalog().await.by_id(t).unwrap().def.indexes.len(), 1);
        let rows = through(&new, t, index, 1).await;
        let own = through_key(&db, t, &[2, 1]);
        assert_eq!(rows, own);
    });
}

/// The row keys of `t` for the given primary keys.
fn through_key(db: &Database, table: u32, keys: &[i32]) -> Vec<Vec<u8>> {
    keys.iter()
        .map(|k| {
            let mut out = Vec::new();
            key::begin(&mut out, db.id(), table, 0);
            key::push(&mut out, &Datum::Int4(*k)).unwrap();
            out
        })
        .collect()
}

#[test]
fn a_unique_index_over_duplicates_fails() {
    run(async {
        let (_, db) = fresh().await;
        define(&db, &["create table t (a int primary key, b int, c date)"]).await;
        let mut s = Session::new(&db, ReadCommitted);
        for (a, b, c) in [
            (1, Datum::Null, Datum::Date(0)),
            (2, Datum::Null, Datum::Date(0)),
            (3, Datum::Int4(7), Datum::Date(0)),
            (4, Datum::Int4(7), Datum::Date(1)),
            (5, Datum::Int4(7), Datum::Date(1)),
        ] {
            s.insert("t", &[Datum::Int4(a), b, c]).await;
        }
        s.commit().await;
        let mut s = Session::new(&db, ReadCommitted);
        let Err(Error::Violation(v)) = s.ddl("create unique index i on t (b, c)").await else {
            panic!()
        };
        assert_eq!(v.error.code.as_str(), "23505");
        assert_eq!(v.error.message, "could not create unique index \"i\"");
        let detail = v.error.detail.as_deref();
        assert_eq!(detail, Some("Key (b, c)=(7, 2000-01-02) is duplicated."));
        let at = (&*v.schema, &*v.table, v.constraint.as_deref());
        assert_eq!(at, ("public", "t", Some("i")));
        drop(s);
        // Nulls are distinct, and the failed name is free again.
        define(&db, &["create unique index i on t (a, b)"]).await;
    });
}

#[test]
fn one_name_is_one_relation() {
    run(async {
        let (_, db) = fresh().await;
        let (mut a, b) = (
            Session::new(&db, ReadCommitted),
            Session::new(&db, ReadCommitted),
        );
        a.ddl("create table t (a int)").await.unwrap();
        let second = |mut s: Session, sql: &'static str| -> common::Pinned<_> {
            Box::pin(async move { s.ddl(sql).await })
        };
        let mut waits = second(b, "create table t (b int)");
        assert!(poll(&mut waits).is_none(), "waits for the first");
        // Unrelated definitions do not.
        define(&db, &["create table u (a int)"]).await;
        a.commit().await;
        let taken = |n| {
            (
                "42P07".to_string(),
                format!("relation \"{n}\" already exists"),
            )
        };
        assert_eq!(code(waits.await), taken("t"));
        let mut s = Session::new(&db, ReadCommitted);
        let skipped = s.ddl("create table if not exists t (z int)").await.unwrap();
        assert_eq!(
            skipped[0].message,
            "relation \"t\" already exists, skipping"
        );
        assert_eq!(code(s.ddl("create index u on t (a)").await), taken("u"));
        drop(s);
        let mut s = Session::new(&db, ReadCommitted);
        let skipped = s
            .ddl("create index if not exists u on t (a)")
            .await
            .unwrap();
        assert_eq!(skipped[0].code, "42P07");
        drop(s);
        // Names made up step aside, names given do not.
        define(
            &db,
            &[
                "create table v_pkey (a int)",
                "create table v (a int primary key, b int unique)",
                "create index on v (b)",
                "create index on v (b)",
            ],
        )
        .await;
        let c = Session::new(&db, ReadCommitted).catalog().await;
        let v = c.find("public", "v").unwrap();
        assert_eq!(v.primary_key_name.as_deref(), Some("v_pkey1"));
        let names: Vec<_> = v.indexes.iter().map(|i| &*i.name).collect();
        assert_eq!(names, ["v_b_key", "v_b_idx", "v_b_idx1"]);
        for (sql, name) in [
            ("create table w (a int constraint t primary key)", "t"),
            ("create table w (a int constraint u unique)", "u"),
        ] {
            assert_eq!(
                code(Session::new(&db, ReadCommitted).ddl(sql).await),
                taken(name)
            );
        }
    });
}

#[test]
fn a_drop_waits_for_writers_and_whoever_waited_sees_it_gone() {
    run(async {
        let (_, db) = fresh().await;
        define(&db, &["create table t (a int primary key)"]).await;
        let mut w = Session::new(&db, ReadCommitted);
        w.insert("t", &[Datum::Int4(1)]).await;
        let mut d = Session::new(&db, ReadCommitted);
        let mut dropping: common::Pinned<_> = Box::pin(async move {
            d.ddl("drop table t").await.unwrap();
            d.ddl("create table t (z int)").await.unwrap();
            d
        });
        assert!(poll(&mut dropping).is_none());
        let mut i = Session::new(&db, ReadCommitted);
        let mut indexing: common::Pinned<_> =
            Box::pin(async move { i.ddl("create index on t (z)").await.map(|n| (n, i)) });
        assert!(poll(&mut indexing).is_none());
        w.commit().await;
        let d = dropping.await;
        assert!(poll(&mut indexing).is_none());
        d.commit().await;
        // It waited on the old table and found the new one.
        indexing.await.unwrap().1.commit().await;
        let c = Session::new(&db, ReadCommitted).catalog().await;
        assert_eq!(c.find("public", "t").unwrap().indexes[0].name, "t_z_idx");
    });
}

#[test]
fn errors_are_postgres_errors() {
    run(async {
        let (_, db) = fresh().await;
        define(&db, &["create table t (a int primary key)"]).await;
        for (sql, state, message) in [
            (
                "create table s.t (a int)",
                "3F000",
                "schema \"s\" does not exist",
            ),
            (
                "create table pg_catalog.t (a int)",
                "42501",
                "permission denied to create \"pg_catalog.t\"",
            ),
            (
                "create index on x (a)",
                "42P01",
                "relation \"x\" does not exist",
            ),
            (
                "create index on s.x (a)",
                "3F000",
                "schema \"s\" does not exist",
            ),
            (
                "create index on t (b)",
                "42703",
                "column \"b\" does not exist",
            ),
            (
                "create index on t_pkey (a)",
                "42809",
                "cannot open relation \"t_pkey\"",
            ),
            ("drop table x", "42P01", "table \"x\" does not exist"),
            ("drop table s.x", "3F000", "schema \"s\" does not exist"),
            ("drop table t_pkey", "42809", "\"t_pkey\" is not a table"),
        ] {
            let e = code(Session::new(&db, ReadCommitted).ddl(sql).await);
            assert_eq!(e, (state.into(), message.into()), "{sql}");
        }
        let e = Session::new(&db, ReadCommitted)
            .ddl("create table s.t (a int)")
            .await;
        assert!(matches!(e, Err(pscale_catalog::Error::Sql(e)) if e.position == Some(14)));
        let mut s = Session::new(&db, ReadCommitted);
        let notices = s.ddl("drop table if exists x, s.x, t, t").await.unwrap();
        let messages: Vec<_> = notices.iter().map(|n| &*n.message).collect();
        assert_eq!(
            messages,
            [
                "table \"x\" does not exist, skipping",
                "schema \"s\" does not exist, skipping"
            ]
        );
        s.commit().await;
        assert_eq!(
            Session::new(&db, ReadCommitted)
                .catalog()
                .await
                .tables()
                .count(),
            0
        );
    });
}

#[test]
fn others_definitions_never_look_like_corruption() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(3)
        .enable_time()
        .build()
        .unwrap();
    rt.block_on(async {
        let (_, db) = fresh().await;
        const READS: usize = 200;
        // How far the reader is. The maker keeps to two tables a read: every table makes reads
        // take longer, so one that ran on would leave a slow machine further and further behind.
        let read = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let relaxed = std::sync::atomic::Ordering::Relaxed;
        let maker = {
            let (db, read) = (Arc::clone(&db), Arc::clone(&read));
            tokio::spawn(async move {
                let mut made = 0;
                while read.load(relaxed) < READS {
                    if made > 2 * read.load(relaxed) {
                        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                        continue;
                    }
                    let sql = format!("create table q{made} (a int, b int unique)");
                    define(&db, &[&sql]).await;
                    made += 1;
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
                made
            })
        };
        // Its own definition makes it read the newest catalog in parts.
        let mut s = Session::new(&db, RepeatableRead);
        s.ddl("create table mine (a int)").await.unwrap();
        for i in 0..READS {
            s.catalog.changed();
            let c = s.catalog().await;
            assert!(c.find("public", "mine").is_some(), "{i}");
            read.store(i + 1, relaxed);
        }
        assert!(maker.await.unwrap() > 0);
    });
}
