//! An index built beside others' writes in a database spread over groups: a commit whose outcome is not known
//! yet holds up its own row, and no other.

#[allow(dead_code)] // The nodes here have no object store.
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

use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use cluster::World;
use pscale_catalog::{Building, Database, Groups, Unnamed, entry};
use pscale_exec::memory::MemoryBudget;
use pscale_exec::scalar::Style;
use pscale_exec::types::Datum;
use pscale_raft::NodeId;
use pscale_sql::parse::parse;
use pscale_sql::utility::{CreateIndex, Utility, utility};
use pscale_txn::Isolation::ReadCommitted;
use pscale_txn::{Current, IfHeld, LockMode, RowOp, RowOps};
use session::common::{self, run};
use session::{Session, path, through};
use spanning::{DB, start, world};

/// The rows of `t`: more than one batch.
const ROWS: i32 = 1100;
/// Two of the second batch: the first is not yet written, the second is another's.
const FREE: i32 = 1030;
const HELD: i32 = 1050;

fn session(db: &Arc<Database>) -> Session {
    Session::over(db, start(db.store(), DB, ReadCommitted), ReadCommitted)
}

fn row(a: i32) -> [Datum; 2] {
    [Datum::Int4(a), Datum::Int4(5000 - a)]
}

/// The key of a row of `t`.
async fn key_of(s: &mut Session, a: i32) -> Vec<u8> {
    let c = s.catalog().await;
    let t = c.find("public", "t").unwrap();
    let mut key = Vec::new();
    entry::row_key(&mut key, DB, &t.rows, &row(a)).unwrap();
    key
}

/// Locks the row in the group of `t`, unless another has it.
async fn lock(s: &Session, key: &[u8], mode: LockMode) -> bool {
    let at = s.txn.at(2).await.unwrap();
    let mut ops = RowOps::default();
    ops.push(RowOp::Lock(key, mode));
    let view = s.txn.view().unwrap();
    let found = at.lock_rows(view, &ops, (IfHeld::Skip, 1)).await.unwrap();
    found[0] == Current::Same
}

/// Whether the row can be locked at once. The leader of its group is this node, so that nothing is sent.
fn is_free(db: &Arc<Database>, key: &[u8]) -> bool {
    let s = session(db);
    let locked = pin!(lock(&s, key, LockMode::NoKeyUpdate));
    let mut cx = Context::from_waker(Waker::noop());
    locked.poll(&mut cx) == Poll::Ready(true)
}

/// The database, and the node that leads the group of `u` alone.
async fn begun() -> (World, Arc<Database>, NodeId) {
    let (mut w, leaders) = (0..200)
        .map(|seed| world(seed, 3))
        .find(|(_, l)| l[0] == l[1] && l[1] != l[2])
        .unwrap();
    let groups = Groups {
        all: vec![1, 2, 3],
        unnamed: Unnamed::Home,
    };
    let home = w.store(leaders[0], 1);
    let db = w.until(Database::open_among(home, DB, groups)).await;
    let db = Arc::new(db.unwrap());
    let mut s = session(&db);
    let made = async {
        for (table, group) in [("t", 2), ("v", 2), ("u", 3)] {
            let sql = format!(
                "create table {table} (a int primary key, b int) with (pscale.group = {group})"
            );
            s.ddl(&sql).await.unwrap();
        }
        for a in 0..ROWS {
            s.insert("t", &row(a)).await;
        }
        s.commit().await;
    };
    w.until(made).await;
    (w, db, leaders[2])
}

fn index() -> CreateIndex {
    let sql = "create unique index concurrently i on t (b)";
    match utility(&parse(sql, true).unwrap()[0], sql).unwrap() {
        Some(Utility::CreateIndex(c)) => *c,
        other => panic!("{other:?}"),
    }
}

/// Whether the build held a row while it waited for a commit that was `after` steps on its way.
async fn waits(after: u64) -> bool {
    let (mut w, db, away) = begun().await;
    let mut s = session(&db);
    let [free, held] = w
        .until(async { [key_of(&mut s, FREE).await, key_of(&mut s, HELD).await] })
        .await;
    s.undo();
    let (c, path, memory) = (index(), path(), MemoryBudget::new(1 << 20));
    let by = Building {
        memory: &memory,
        style: <&Style>::default(),
    };
    let mut build = Box::pin(db.create_index_online(&c, &path, (by, None)));
    let mut cx = Context::from_waker(Waker::noop());
    // Until it is defined.
    loop {
        assert!(build.as_mut().poll(&mut cx).is_pending());
        w.step();
        tokio::task::yield_now().await;
        let mut s = session(&db);
        let c = w.until(s.catalog()).await;
        if c.find("public", "t").unwrap().indexes.len() == 1 {
            break;
        }
    }
    let mut other = session(&db);
    let wrote = async {
        other.insert("u", &row(1)).await;
        other.insert("v", &row(1)).await;
        assert!(lock(&other, &held, LockMode::Update).await);
    };
    w.until(wrote).await;
    let mut commit = Box::pin(other.txn.commit());
    for _ in 0..after {
        assert!(commit.as_mut().poll(&mut cx).is_pending(), "{after}");
        w.step();
        tokio::task::yield_now().await;
    }
    w.crash(away);
    let (mut waited, mut held_for) = (false, 0);
    for _ in 0..100 {
        assert!(build.as_mut().poll(&mut cx).is_pending());
        held_for = if is_free(&db, &free) { 0 } else { held_for + 1 };
        // Its own commit takes fewer.
        if held_for == 20 {
            waited = true;
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert!(build.as_mut().poll(&mut cx).is_pending());
            assert!(is_free(&db, &free), "{after}");
            break;
        }
        w.step();
        tokio::task::yield_now().await;
    }
    w.start(away);
    let ends = async {
        let (built, _) = tokio::join!(build, commit);
        assert!(built.unwrap().is_some_and(|notice| notice.is_none()));
    };
    w.until(ends).await;
    let mut s = session(&db);
    let checked = async {
        let c = s.catalog().await;
        let t = c.find("public", "t").unwrap();
        assert!(t.unready.is_empty());
        let mut led_to = through(&s, t.def.id, t.indexes[0].id, 2).await;
        led_to.sort();
        let rows = through(&s, t.def.id, 0, 2).await;
        assert!(
            led_to == rows,
            "{after}: {} of {}",
            led_to.len(),
            rows.len()
        );
        assert_eq!(led_to.len(), ROWS as usize);
    };
    w.until(checked).await;
    waited
}

/// AC-661: rows that the build has locked are not kept while it waits for another's commit to be decided.
#[test]
fn a_commit_in_doubt_holds_up_no_row_but_its_own() {
    run(async {
        let mut waited = 0;
        // After more, the other group has voted too.
        for after in 1..4 {
            waited += u32::from(waits(after).await);
        }
        assert!(waited > 0);
    });
}
