//! Partitions of equal remainder lie in one group (AC-94), whatever came first and whatever groups the
//! server has by then.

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
use std::time::Duration;

use cluster::World;
use pscale_catalog::{Database, Error, Groups, Unnamed};
use pscale_store::{Limits, Store, StoreError};
use pscale_txn::Isolation::ReadCommitted;
use session::common::run;
use session::{Session, common};
use spanning::{DB, start, world};

/// `f`, while the world and tokio's timers go on together, a millisecond at a time.
async fn in_step<T>(w: &mut World, f: impl Future<Output = T>) -> T {
    tokio::time::pause();
    let mut f = std::pin::pin!(f);
    loop {
        tokio::select! {
            biased;
            r = &mut f => return r,
            () = tokio::time::sleep(Duration::from_millis(1)) => w.step(),
        }
    }
}

async fn open(home: Store, all: &[u64]) -> Arc<Database> {
    let groups = Groups {
        all: all.to_vec(),
        unnamed: Unnamed::Home,
    };
    Arc::new(Database::open_among(home, DB, groups).await.unwrap())
}

fn session(db: &Arc<Database>) -> Session {
    Session::over(db, start(db.store(), DB, ReadCommitted), ReadCommitted)
}

fn part(table: &str, modulus: u32, remainder: u32) -> String {
    format!(
        "create table {table}{remainder} partition of {table} \
         for values with (modulus {modulus}, remainder {remainder})"
    )
}

#[test]
fn equal_remainders_lie_in_one_group() {
    run(async {
        let (mut w, leaders) = world(1, 3);
        // The server has two groups at first, and the database's anchor is the second.
        let db = w.until(open(w.store(leaders[1], 2), &[1, 2])).await;
        let mut s = session(&db);
        let made = async {
            for t in ["t", "s"] {
                let sql = format!("create table {t} (a int primary key) partition by hash (a)");
                s.ddl(&sql).await.unwrap();
            }
            for r in [3, 0, 2] {
                s.ddl(&part("t", 5, r)).await.unwrap();
                s.ddl(&part("s", 5, r)).await.unwrap();
            }
            s.commit().await;
        };
        w.until(made).await;
        let db = w.until(open(w.store(leaders[1], 2), &[1, 2, 3])).await;
        let mut s = session(&db);
        let made = async {
            for r in [4, 1] {
                s.ddl(&part("s", 5, r)).await.unwrap();
                s.ddl(&part("t", 5, r)).await.unwrap();
            }
            let sql = "create table u (a bigint primary key) partition by hash (a)";
            s.ddl(sql).await.unwrap();
            for r in 0..5 {
                s.ddl(&part("u", 5, r)).await.unwrap();
            }
            // One goes where it is told to.
            let own = "create table v partition of w for values with (modulus 1, remainder 0)";
            s.ddl("create table w (a int) partition by hash (a)")
                .await
                .unwrap();
            s.ddl(&format!("{own} with (pscale.group = 3)"))
                .await
                .unwrap();
            let c = s.catalog().await;
            let group = |name: &str| c.find("public", name).unwrap().group;
            for t in ["t", "s", "u"] {
                let all: Vec<u64> = (0..5).map(|r| group(&format!("{t}{r}"))).collect();
                // The anchor is the first of the two, and what came later is none of them.
                assert_eq!(all, [2, 1, 2, 1, 2], "{t}");
                assert_eq!(group(t), 2);
            }
            assert_eq!(group("v"), 3);
            s.commit().await;
        };
        w.until(made).await;
    });
}

/// Writers of one partition that overlap for ever, one of whom comes to another each time: a definition of
/// the whole table is made in the end, and nobody deadlocks (OQ-102).
#[test]
fn writers_that_overlap_for_ever_do_not_put_a_definition_off_for_ever() {
    run(async {
        let (mut w, leaders) = spanning::apart(3);
        let db = w.until(open(w.store(leaders[0], 1), &[1, 2, 3])).await;
        let mut s = session(&db);
        let made = async {
            s.ddl("create table t (a int primary key, b int) partition by hash (a)")
                .await
                .unwrap();
            for r in 0..3 {
                s.ddl(&part("t", 3, r)).await.unwrap();
            }
            s.commit().await;
        };
        w.until(made).await;
        let time = w.time.clone();
        let wait = async |ms: u64| {
            let until = time.ms() + ms;
            std::future::poll_fn(|_| match time.ms() < until {
                true => std::task::Poll::Pending,
                false => std::task::Poll::Ready(()),
            })
            .await;
        };
        // Each has the last partition for 30 ms and takes it again after ten, a third of a turn after another.
        let writes = async |from: i32, later: u64| {
            wait(later).await;
            for n in 0.. {
                let mut s = session(&db);
                for table in ["t2", "t1"] {
                    let row = [from + n, 0].map(pscale_exec::types::Datum::Int4);
                    s.insert(table, &row).await;
                    wait(15).await;
                }
                s.commit().await;
                wait(10).await;
            }
        };
        let defines = async {
            wait(50).await;
            let mut d = session(&db);
            let from = time.ms();
            d.ddl("create index on t (b)").await.unwrap();
            d.commit().await;
            time.ms() - from
        };
        let [one, two, three] = [0, 1, 2].map(|i| writes(i << 20, i as u64 * 13));
        let took = in_step(&mut w, async {
            tokio::select! {
                took = defines => took,
                () = one => unreachable!(),
                () = two => unreachable!(),
                () = three => unreachable!(),
            }
        })
        .await;
        // It let them pass for as long as `deadlock_timeout`, a second, and then no more.
        assert!((1_000..12_000).contains(&took), "{took} ms");
    });
}

/// A definition that waits for a writer gives up once `lock_timeout` is over, however it waited.
#[test]
fn a_definition_waits_as_long_as_it_may() {
    run(async {
        let (mut w, leaders) = spanning::apart(3);
        let db = w.until(open(w.store(leaders[0], 1), &[1, 2, 3])).await;
        let time = w.time.clone();
        let mut s = session(&db);
        let waited = Box::pin(async {
            s.ddl("create table t (a int primary key, b int) partition by hash (a)")
                .await
                .unwrap();
            for r in 0..3 {
                s.ddl(&part("t", 3, r)).await.unwrap();
            }
            s.commit().await;
            let row = [1, 0].map(pscale_exec::types::Datum::Int4);
            let mut s = session(&db);
            s.insert("t2", &row).await;
            let mut d = session(&db);
            d.txn.set_limits(Limits {
                deadlock: Duration::from_millis(1_000),
                lock: Some(Duration::from_millis(1_500)),
                ..Limits::default()
            });
            let from = time.ms();
            let e = d.ddl("create index on t (b)").await.unwrap_err();
            assert!(matches!(e, Error::Store(StoreError::LockTimeout)), "{e:?}");
            time.ms() - from
        });
        let took = in_step(&mut w, waited).await;
        assert!((1_400..1_900).contains(&took), "{took} ms");
    });
}
