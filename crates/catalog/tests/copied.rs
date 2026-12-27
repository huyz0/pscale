//! Tables with a copy in every group: what may be one, and that what definitions do to rows they do to every
//! copy (OQ-103).

/// The nodes here have no object store.
#[allow(dead_code)]
mod cell {
    pub struct Cell;

    impl Cell {
        pub fn shared<T>(&self, _: u64) -> T {
            unreachable!("no object store")
        }
    }
}
#[path = "../../store/tests/cluster/mod.rs"]
mod cluster;
mod session;
#[path = "../../store/tests/spanning/mod.rs"]
mod spanning;

use std::sync::Arc;

use pscale_catalog::{Database, Groups, Unnamed, key};
use pscale_exec::types::Datum;
use pscale_store::Store;
use pscale_txn::Isolation::ReadCommitted;
use pscale_txn::LockMode;
use session::common::run;
use session::{Session, code, common, through};
use spanning::{DB, start, world};

const COPIED: &str = "with (pscale.replicate = 'all_groups')";

async fn open(home: Store, all: &[u64], unnamed: Unnamed) -> Arc<Database> {
    let all = all.to_vec();
    let groups = Groups { all, unnamed };
    Arc::new(Database::open_among(home, DB, groups).await.unwrap())
}

fn session(db: &Arc<Database>) -> Session {
    Session::over(db, start(db.store(), DB, ReadCommitted), ReadCommitted)
}

async fn groups(s: &mut Session, table: &str) -> Vec<u64> {
    let c = s.catalog().await;
    c.find("public", table).unwrap().groups().to_vec()
}

#[test]
fn definitions_reach_every_copy() {
    run(async {
        let (mut w, leaders) = world(1, 3);
        // The anchor comes first, whatever its number.
        let db = w
            .until(open(w.store(leaders[1], 2), &[1, 2, 3], Unnamed::Home))
            .await;
        let mut s = session(&db);
        let all = async {
            let sql = format!("create table r (a int primary key, b int) {COPIED}");
            s.ddl(&sql).await.unwrap();
            assert_eq!(groups(&mut s, "r").await, [2, 1, 3]);
            for a in 0..5 {
                s.insert("r", &[a, a % 2].map(Datum::Int4)).await;
            }
            s.commit().await;

            let mut s = session(&db);
            s.ddl("create index i on r (b)").await.unwrap();
            let c = s.catalog().await;
            let r = c.find("public", "r").unwrap();
            let (id, index) = (r.def.id, r.indexes[0].id);
            let there = through(&s, id, index, 2).await;
            assert_eq!(there.len(), 5);
            for g in [1, 3] {
                assert_eq!(through(&s, id, 0, g).await.len(), 5);
                assert_eq!(through(&s, id, index, g).await, there, "group {g}");
            }
            s.commit().await;

            // What a definition ends goes with the next merge in each group, which a mark there asks for. Few rows
            // are deleted one by one.
            for sql in ["drop index i", "truncate r", "drop table r"] {
                let mut s = session(&db);
                let r = s.catalog().await;
                let heap = r.find("public", "r").unwrap().def.heap;
                s.ddl(sql).await.unwrap();
                let mut mark = Vec::new();
                let over = if sql == "drop index i" { index } else { heap };
                key::begin(&mut mark, db.id(), id, over);
                for g in [1, 2, 3] {
                    if sql == "truncate r" {
                        assert!(through(&s, id, heap, g).await.is_empty(), "group {g}");
                        continue;
                    }
                    let at = s.txn.at(g).await.unwrap();
                    let marked = at.read_latest(&mark, |v| v.is_some()).await;
                    assert!(marked.unwrap(), "{sql}, group {g}");
                }
                s.commit().await;
            }
        };
        w.until(all).await;
    });
}

/// As long as the world takes for `n` steps, of a millisecond each.
async fn steps(n: usize) {
    for _ in 0..n {
        tokio::task::yield_now().await;
    }
}

/// Its rows are written without locks of their own, so whoever comes next, whose definition does not lock them
/// either, has to wait until they are settled in each group.
#[test]
fn a_new_table_with_rows_is_locked_at_every_copy() {
    run(async {
        let (mut w, leaders) = world(1, 3);
        let db = w
            .until(open(w.store(leaders[0], 1), &[1, 2, 3], Unnamed::InTurn))
            .await;
        let all = async {
            for (name, with) in [("r", COPIED), ("t", "with (pscale.group = 3)")] {
                let mut s = session(&db);
                s.ddl(&format!("create table {name} {with} as select 1 as a"))
                    .await
                    .unwrap();
                let c = s.catalog().await;
                let id = c.find("public", name).unwrap().def.id;
                let away: Vec<u64> = groups(&mut s, name).await;
                let away = away.into_iter().filter(|g| *g != 1);
                let mut waiting = Vec::new();
                for g in away {
                    let txn = start(db.store(), DB, ReadCommitted);
                    let lock = {
                        let db = Arc::clone(&db);
                        async move { db.lock_table(&txn, (id, g), LockMode::Share).await }
                    };
                    let mut lock = Box::pin(lock);
                    tokio::select! {
                        biased;
                        _ = &mut lock => panic!("{name}, group {g}"),
                        () = steps(1000) => {}
                    }
                    waiting.push(lock);
                }
                assert_eq!(waiting.len(), if name == "r" { 2 } else { 1 });
                s.commit().await;
                for lock in waiting {
                    lock.await.unwrap();
                }
            }
        };
        w.until(all).await;
    });
}

#[test]
fn a_table_has_copies_if_it_says_so_or_the_server_does() {
    run(async {
        let (mut w, leaders) = world(1, 3);
        let db = w
            .until(open(w.store(leaders[0], 1), &[1, 2], Unnamed::Everywhere))
            .await;
        let mut s = session(&db);
        let made = async {
            s.ddl("create table r (a int)").await.unwrap();
            s.ddl("create table t (a int) with (pscale.group = 2)")
                .await
                .unwrap();
            assert_eq!(groups(&mut s, "r").await, [1, 2]);
            assert_eq!(groups(&mut s, "t").await, [2]);
            s.commit().await;
        };
        w.until(made).await;
        // A group that comes later gets no copies: the database is spread over those that it began with.
        let db = w
            .until(open(w.store(leaders[0], 1), &[1, 2, 3], Unnamed::Home))
            .await;
        let mut s = session(&db);
        let made = async {
            s.ddl(&format!("create table l (a int) {COPIED}"))
                .await
                .unwrap();
            s.ddl("create table t2 (a int)").await.unwrap();
            assert_eq!(groups(&mut s, "r").await, [1, 2]);
            assert_eq!(groups(&mut s, "l").await, [1, 2]);
            assert_eq!(groups(&mut s, "t2").await, [1]);
        };
        w.until(made).await;
    });
}

#[test]
fn others_have_none() {
    run(async {
        let refused = |r| {
            let (code, says) = code(r);
            assert_eq!(code, "0A000", "{says}");
        };
        let (mut w, leaders) = world(1, 3);
        let db = w
            .until(open(w.store(leaders[0], 1), &[1, 2, 3], Unnamed::Home))
            .await;
        let all = async {
            let divided = format!("create table d (a int) partition by hash (a) {COPIED}");
            refused(session(&db).ddl(&divided).await);
            let mut s = session(&db);
            for sql in [
                "create table d (a int) partition by hash (a)",
                &format!("create table r (a int) {COPIED}"),
            ] {
                s.ddl(sql).await.unwrap();
            }
            s.commit().await;
            let values = "for values with (modulus 2, remainder 0)";
            let part = format!("create table p partition of d {values} {COPIED}");
            refused(session(&db).ddl(&part).await);
            let attach = format!("alter table d attach partition r {values}");
            refused(session(&db).ddl(&attach).await);
        };
        w.until(all).await;

        // A database in one group has nowhere to copy to.
        let (_store, db) = session::fresh().await;
        let mut s = Session::new(&db, ReadCommitted);
        let r = s.ddl(&format!("create table r (a int) {COPIED}")).await;
        assert_eq!(code(r).0, "22023");
    });
}
