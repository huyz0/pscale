//! What is left in the store of the comments on what is dropped or made again, and how long they are.

mod session;

use std::sync::Arc;

use pscale_catalog::Database;
use pscale_exec::types::Datum;
use pscale_txn::Isolation::ReadCommitted;
use session::common::{poll_pinned, run};
use session::{Session, code, define, fresh, through};

/// `pg_class` and `pg_constraint`.
const RELATION: u32 = 1259;
const CONSTRAINT: u32 = 2606;
/// The system table that has the comments.
const COMMENTS: u32 = 19;
/// The longest comment.
const MOST: usize = (1 << 20) - 256;

/// What each of `of` has a comment on, and how many are stored.
async fn look(db: &Arc<Database>) -> (Vec<(u32, u32, i32, String)>, usize) {
    let mut s = Session::new(db, ReadCommitted);
    let seen = s.catalog().await;
    let all = seen.comments();
    let all = all.map(|((class, id, sub), c)| (class, id, sub, c.unwrap_or("none").to_string()));
    let stored = through(&s, COMMENTS, 0, db.home()).await.len();
    (all.collect(), stored)
}

#[test]
fn comments_are_there_after_a_restart_and_go_with_what_has_them() {
    run(async {
        let (store, db) = fresh().await;
        define(
            &db,
            &[
                "create table t (a int primary key, b int unique, c int)",
                "create index i on t (c)",
                "create view v as select a from t",
                "create sequence s",
                "comment on table t is 'table'",
                "comment on column t.c is 'column'",
                "comment on index i is 'index'",
                "comment on index t_b_key is 'key'",
                "comment on constraint t_b_key on t is 'unique'",
                "comment on view v is 'view'",
                "comment on column v.a is 'of a view'",
                "comment on sequence s is 'sequence'",
            ],
        )
        .await;
        let before = look(&db).await;
        assert_eq!((before.0.len(), before.1), (8, 8));
        let db = Arc::new(Database::open(store, db.id()).await.unwrap());
        assert_eq!(look(&db).await, before);

        // Those on a column or an index go with it, and the rest with the table.
        define(&db, &["drop index i", "alter table t drop column c"]).await;
        let (seen, stored) = look(&db).await;
        assert_eq!((seen.len(), stored), (6, 6));
        define(&db, &["drop view v", "drop sequence s"]).await;
        assert_eq!(look(&db).await.1, 3);
        define(&db, &["drop table t"]).await;
        assert_eq!(look(&db).await, (vec![], 0));
    });
}

#[test]
fn a_cascade_takes_comments_along() {
    run(async {
        let (_, db) = fresh().await;
        define(&db, &["create sequence s"]).await;
        let seen = Session::new(&db, ReadCommitted).catalog().await;
        let s = seen.sequences().next().unwrap().id;
        let asks = format!("check (b < nextval('{s}'::regclass))");
        define(
            &db,
            &[
                "create table p (a int primary key)",
                &format!(
                    "create table t (a int constraint k references p, b int constraint c {asks})"
                ),
                "comment on constraint k on t is 'refers'",
                "comment on constraint c on t is 'asks'",
            ],
        )
        .await;
        assert_eq!(look(&db).await.1, 2);
        define(&db, &["drop table p cascade"]).await;
        let (seen, stored) = look(&db).await;
        assert_eq!((&*seen[0].3, stored), ("asks", 1));
        define(&db, &["drop sequence s cascade"]).await;
        assert_eq!(look(&db).await, (vec![], 0));
    });
}

#[test]
fn an_index_that_is_made_again_keeps_its_comments() {
    run(async {
        let (_, db) = fresh().await;
        define(
            &db,
            &[
                "create table t (a int primary key, b int unique)",
                "comment on index t_b_key is 'key'",
                "comment on constraint t_b_key on t is 'unique'",
            ],
        )
        .await;
        for how in ["truncate t", "alter table t alter column b type bigint"] {
            let mut s = Session::new(&db, ReadCommitted);
            for i in 0..600 {
                let b = match how {
                    "truncate t" => Datum::Int4(i),
                    _ => Datum::Int4(-i),
                };
                s.insert("t", &[Datum::Int4(i), b]).await;
            }
            s.commit().await;
            let (was, _) = look(&db).await;
            define(&db, &[how]).await;
            let mut s = Session::new(&db, ReadCommitted);
            let id = s.catalog().await.find("public", "t").unwrap().indexes[0].id;
            let want = vec![
                (RELATION, id, 0, "key".to_string()),
                (CONSTRAINT, id, 0, "unique".to_string()),
            ];
            assert_eq!(look(&db).await, (want, 2), "{how}");
            assert_ne!(was[0].1, id, "{how}");
        }
    });
}

#[test]
fn comments_are_bounded_one_by_one_and_together() {
    run(async {
        let (_, db) = fresh().await;
        let columns: Vec<String> = (0..17).map(|i| format!("c{i} int")).collect();
        define(&db, &[&format!("create table t ({})", columns.join(", "))]).await;
        let on =
            |i: usize, len: usize| format!("comment on column t.c{i} is '{}'", "x".repeat(len));
        let refused = async |sql: &str| {
            let mut s = Session::new(&db, ReadCommitted);
            let e = code(s.ddl(sql).await);
            s.undo();
            assert_eq!(e.0, "54000", "{}", e.1);
        };
        refused(&on(0, MOST + 1)).await;
        for i in 0..16 {
            define(&db, &[&on(i, MOST)]).await;
        }
        // One of them again counts once, short ones not at all.
        define(&db, &[&on(3, MOST), &on(16, 4 << 10)]).await;
        refused(&on(16, (4 << 10) + 1)).await;
        define(&db, &["comment on column t.c3 is null", &on(16, 5 << 10)]).await;
        assert_eq!(look(&db).await.0.len(), 16);

        // Two at once count each other's.
        define(&db, &["comment on column t.c16 is null"]).await;
        let mut one = Session::new(&db, ReadCommitted);
        one.ddl(&on(3, MOST)).await.unwrap();
        let mut other = Session::new(&db, ReadCommitted);
        let long = on(16, 5 << 10);
        let mut waits = Box::pin(other.ddl(&long));
        assert!(poll_pinned(waits.as_mut()).is_none());
        one.commit().await;
        assert_eq!(code(waits.await).0, "54000");
    });
}
