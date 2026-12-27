//! Definitions in a database spread over groups that three nodes lead, whose nodes die at every
//! step of a commit: the catalog's group and the table's agree on what was defined.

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

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::future::poll_fn;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use cluster::World;
use pscale_catalog::{Database, Error, Groups, Unnamed, key};
use pscale_exec::types::Datum;
use pscale_store::{Ended, Store, StoreError, over};
use pscale_txn::Isolation::{self, ReadCommitted, RepeatableRead};
use pscale_txn::{LockMode, TxnError};
use session::common::{self, run};
use session::{Session, numbers_with_rows, through};
use spanning::{DB, ERROR, apart, start};

const TABLES: u64 = 2; // The catalog's group is the first.

async fn open(home: Store) -> Arc<Database> {
    let groups = Groups {
        all: vec![1, 2, 3],
        unnamed: Unnamed::Home,
    };
    Arc::new(Database::open_among(home, DB, groups).await.unwrap())
}

fn session(db: &Arc<Database>, iso: Isolation) -> Session {
    Session::over(db, start(db.store(), DB, iso), iso)
}

fn row(a: i32) -> [Datum; 2] {
    [Datum::Int4(a), Datum::Int4(100 - a)]
}

/// How a commit ended, as far as the client heard: true if it was made, false if it was not.
type Heard = Rc<RefCell<Option<bool>>>;

fn hear(heard: &Heard, r: Result<Ended, StoreError>) {
    match r {
        Ok(e) => *heard.borrow_mut() = Some(e == Ended::Committed),
        Err(StoreError::Unknown) => {}
        Err(_) => *heard.borrow_mut() = Some(false),
    }
}

/// `CREATE TABLE t` with a row, both in their groups.
async fn prepare(w: &mut World, db: &Arc<Database>) {
    let mut s = session(db, ReadCommitted);
    let made = async {
        s.ddl("create table t (a int primary key, b int) with (pscale.group = 2)")
            .await
            .unwrap();
        s.insert("t", &row(1)).await;
        s.commit().await;
    };
    w.until(made).await;
}

type Running = Pin<Box<dyn Future<Output = ()>>>;

/// `sql` is committed while a transaction at `iso` that is older inserts a row, and
/// `after` steps into that the leader of group `lost` dies. Returns whether the commit was made.
async fn dies(sql: &'static str, iso: Isolation, lost: u64, after: u64) -> bool {
    let (mut w, leaders) = apart(3);
    let home = w.store(leaders[0], 1);
    let db = w.until(open(home)).await;
    prepare(&mut w, &db).await;
    let mut k = session(&db, ReadCommitted);
    w.until(k.ddl("create index k on t (b)")).await.unwrap();
    w.until(k.commit()).await;
    let mut old = session(&db, iso);
    let t = w.until(old.catalog()).await;
    let t = t.find("public", "t").unwrap();
    let (t, k) = (t.def.id, t.indexes[0].id);
    let mut d = session(&db, ReadCommitted);
    w.until(d.ddl(sql)).await.unwrap();
    if sql.contains("table u") {
        w.until(d.insert("u", &row(7))).await;
    }
    let (defined, wrote) = (Heard::default(), Heard::default());
    let mut all: Vec<Running> = Vec::new();
    let heard = defined.clone();
    all.push(Box::pin(async move {
        hear(&heard, d.txn.commit().await);
    }));
    let heard = wrote.clone();
    all.push(Box::pin(async move {
        // It waits for the definition, which has the table's lock.
        match old.try_insert("t", &row(2)).await {
            Ok(()) => hear(&heard, old.txn.commit().await),
            Err(Error::Sql(e)) => panic!("{e:?}"),
            Err(_) => *heard.borrow_mut() = Some(false),
        }
    }));
    drop(db);
    let mut cx = Context::from_waker(Waker::noop());
    for step in 0..20_000 {
        if step == after {
            if lost == 1 {
                all.clear();
            }
            w.crash(leaders[lost as usize - 1]);
        }
        if step == after + 40 {
            w.start(leaders[lost as usize - 1]);
        }
        all.retain_mut(|s| s.as_mut().poll(&mut cx).is_pending());
        if step > after + 40 && all.is_empty() {
            break;
        }
        w.step();
        tokio::task::yield_now().await;
    }
    assert!(
        all.is_empty(),
        "somebody waits for ever: {sql} {lost} {after}"
    );
    // The next leader reads the catalog, what is in doubt or not.
    let at = w.elect(1);
    w.elect(TABLES);
    let home = w.store(at, 1);
    let db = w.until(open(home)).await;
    let what = format!("{sql}, {iso:?}, group {lost} lost after {after}");
    let mut s = session(&db, ReadCommitted);
    let checked = async {
        s.ddl("create table later (a int primary key, b int) with (pscale.group = 2)")
            .await
            .unwrap();
        let c = s.catalog().await;
        let ids: Vec<u32> = c.tables().map(|t| t.def.id).collect();
        let once: BTreeSet<u32> = ids.iter().copied().collect();
        assert_eq!(ids.len(), once.len(), "{what}");
        let made = match sql.split(' ').next() {
            _ if sql == "drop index k" => c.by_id(t).unwrap().indexes.is_empty(),
            Some("drop") => c.find("public", "t").is_none(),
            _ if sql.contains("table") => {
                let u = c.find("public", "u");
                if let Some(u) = u {
                    // Whatever took its id would have its rows.
                    let later = c.find("public", "later").unwrap();
                    assert!(later.def.id > u.def.id, "{what}");
                    let rows = through(&s, u.def.id, 0, u.group).await;
                    assert_eq!(rows.len(), 1, "{what}");
                }
                u.is_some()
            }
            _ => c.by_id(t).unwrap().indexes.len() == 2,
        };
        if let Some(heard) = *defined.borrow() {
            assert_eq!(made, heard, "{what}");
        }
        // Its group knows that the rows and entries are over if and only if the catalog does.
        let there = s.txn.at(TABLES).await.unwrap();
        for id in [0, k] {
            let mut mark = Vec::new();
            key::begin(&mut mark, DB, t, id);
            let gone = there.read_latest(&mark, |v| v.map(over::is_gone));
            let of = c.by_id(t);
            let is_there = of.is_some_and(|t| id == 0 || t.indexes.iter().any(|i| i.id == id));
            let expected = (!is_there).then_some(of.is_none());
            assert_eq!(gone.await.unwrap(), expected, "{what}, {id}");
        }
        if let Some(t) = c.by_id(t) {
            let rows = through(&s, t.def.id, 0, t.group).await;
            if let Some(heard) = *wrote.borrow() {
                assert_eq!(rows.len() == 2, heard, "{what}");
            }
            let mut there = BTreeSet::from([0]);
            for i in &t.indexes {
                there.insert(i.id);
                let mut led_to = through(&s, t.def.id, i.id, t.group).await;
                led_to.sort();
                assert_eq!(led_to, rows, "{what}");
            }
            let mut left = numbers_with_rows(&s, t.def.id, TABLES).await;
            if made && sql == "drop index k" {
                // Until they are merged.
                assert!(left.remove(&k), "{what}");
            }
            assert_eq!(left, there, "{what}");
            // Nobody holds the table's lock.
            s.ddl("drop table t").await.unwrap();
        }
        assert_eq!(s.txn.commit().await, Ok(Ended::Committed), "{what}");
        made
    };
    let made = w.until(checked).await;
    w.run(Duration::from_secs(1));
    made
}

fn sweep(sql: &'static str, lost: u64) {
    let (mut made, mut not) = (0, 0);
    let all = (0..60).flat_map(|after| [(after, ReadCommitted), (after, RepeatableRead)]);
    for (after, iso) in all {
        match run(dies(sql, iso, lost, after)) {
            true => made += 1,
            false => not += 1,
        }
    }
    assert!(made > 10 && not > 0, "{sql} {lost}: {made} made, {not} not");
}

#[test]
fn an_index_is_there_whole_or_not_at_all() {
    sweep("create index i on t (b)", 1);
    sweep("create index i on t (b)", 2);
}

#[test]
fn a_table_dropped_is_gone_or_as_it_was() {
    sweep("drop table t", 1);
    sweep("drop table t", 2);
}

#[test]
fn so_is_an_index() {
    sweep("drop index k", 1);
    sweep("drop index k", 2);
}

#[test]
fn a_table_made_in_doubt_keeps_its_id() {
    let sql = "create table u (a int primary key, b int) with (pscale.group = 2)";
    sweep(sql, 1);
    sweep(sql, 2);
}

/// A definition is shown by the table's group first, whose leader's clock is before the catalog's
/// by more than either says: a writer that has the table's lock knows of the index all the same.
#[test]
fn a_writer_with_the_lock_knows_the_index_whatever_the_clocks_say() {
    run(async {
        for iso in [ReadCommitted, RepeatableRead] {
            let (mut w, home) = (0..200)
                .find_map(|seed| {
                    let mut w = World::new(seed, 3, 3);
                    w.settings.clock_error = Some(ERROR);
                    w.settings.txn.several_groups = true;
                    w.nodes.get_mut(&2).unwrap().ahead = 150_000_000;
                    w.settings.txn.max_offset = Duration::from_millis(50);
                    w.start_all();
                    let home = w.elect(1);
                    (home != 2 && w.elect(TABLES) == 2).then_some((w, home))
                })
                .unwrap();
            let store = w.store(home, 1);
            let db = w.until(open(store)).await;
            prepare(&mut w, &db).await;
            let mut old = session(&db, iso);
            w.until(old.catalog()).await;
            let mut d = session(&db, ReadCommitted);
            w.until(d.ddl("create index i on t (b)")).await.unwrap();
            // It has seen the catalog, and waits for the lock, when the definition commits.
            let both = async {
                let wrote = async {
                    old.insert("t", &row(2)).await;
                    old.commit().await;
                };
                tokio::join!(wrote, d.commit());
            };
            w.until(both).await;
            // What the wrong clock does break: until then a new snapshot may miss the row.
            w.run(Duration::from_millis(300));
            let mut s = session(&db, ReadCommitted);
            let checked = async {
                let c = s.catalog().await;
                let t = c.find("public", "t").unwrap();
                let rows = through(&s, t.def.id, 0, t.group).await;
                let mut led_to = through(&s, t.def.id, t.indexes[0].id, t.group).await;
                led_to.sort();
                assert_eq!((rows.len(), led_to), (2, rows.clone()), "{iso:?}");
            };
            w.until(checked).await;
        }
    });
}

/// The node that led the catalog's group is out of touch with the log and, its clock standing still,
/// takes its lease to hold. An index made elsewhere meanwhile must not be missed by a writer there,
/// whose commit is of the table's group alone, nor that the table is gone.
#[test]
fn a_leader_that_is_over_and_does_not_know_writes_no_row_by_its_old_catalog() {
    run(async {
        let index = "create index i on t (b)";
        for (iso, definition) in [
            (ReadCommitted, index),
            (RepeatableRead, index),
            (ReadCommitted, "drop table t"),
        ] {
            let (mut w, leaders) = apart(3);
            let old_home = leaders[0];
            let db = w.until(open(w.store(old_home, 1))).await;
            prepare(&mut w, &db).await;
            let mut old = session(&db, iso);
            w.until(old.catalog()).await;

            w.net.lock().unwrap().deaf.insert(old_home);
            w.nodes.get_mut(&old_home).unwrap().stands = true;
            let new_home = loop {
                w.step();
                if let Some(&id) = w.serving(1).iter().find(|&&id| id != old_home) {
                    break id;
                }
            };
            let new = w.until(open(w.store(new_home, 1))).await;
            let mut d = session(&new, ReadCommitted);
            w.until(d.ddl(definition)).await.unwrap();
            w.until(d.commit()).await;

            assert!(
                w.serving(1).contains(&old_home),
                "it believes that it leads"
            );
            for mut s in [old, session(&db, iso)] {
                match w.until(s.try_insert("t", &row(2))).await {
                    Err(Error::Store(StoreError::Txn(TxnError::SerializationFailure))) => {}
                    r => panic!("{iso:?}: {definition}: {r:?}"),
                }
            }
            if definition != index {
                continue;
            }
            // Where the catalog is led now the row goes in, with its entry.
            let mut s = session(&new, iso);
            let checked = async {
                s.insert("t", &row(2)).await;
                let t = s.catalog().await;
                let t = t.find("public", "t").unwrap();
                let led_to = through(&s, t.def.id, t.indexes[0].id, t.group).await;
                assert_eq!(led_to.len(), 2);
                s.commit().await;
            };
            w.until(checked).await;
        }
    });
}

/// A statement asks for a row of another node along with its table's lock, in the view that it has by
/// then. That view does for the whole statement, unless the table was defined anew after it.
#[test]
fn a_row_comes_with_the_lock_of_a_table_that_is_as_the_view_shows_it() {
    run(async {
        let (mut w, leaders) = apart(3);
        let db = w.until(open(w.store(leaders[0], 1))).await;
        prepare(&mut w, &db).await;
        let (mut old, new) = (session(&db, ReadCommitted), session(&db, ReadCommitted));
        let table = {
            let c = w.until(old.catalog()).await;
            c.find("public", "t").unwrap().def.id
        };
        let key = |a| {
            let mut k = Vec::new();
            key::begin(&mut k, DB, table, 0);
            assert!(key::find(&mut k, &[Datum::Int4(a)]).unwrap());
            k
        };
        let ask = async |s: &Session, view, a| {
            let (t, k) = ((table, TABLES), key(a));
            let both = db.lock_table_and_read(&s.txn, t, LockMode::Share, (view, &k, None));
            both.await.unwrap()
        };
        let before = old.txn.view().unwrap();
        let there = w.until(ask(&new, new.txn.view().unwrap(), 1)).await;
        assert!(there.unwrap().is_some());
        let none = w.until(ask(&new, new.txn.view().unwrap(), 7)).await;
        assert_eq!(none, Some(None));
        w.until(new.commit()).await;

        let mut d = session(&db, ReadCommitted);
        w.until(d.ddl("create index i on t (b)")).await.unwrap();
        w.until(d.commit()).await;
        assert_eq!(w.until(ask(&old, before, 1)).await, None);
        // The lock is there: the next view shows what the table is now.
        old.txn.statement().unwrap();
        let there = w.until(ask(&old, old.txn.view().unwrap(), 1)).await;
        assert!(there.unwrap().is_some());
        w.until(old.commit()).await;
    });
}

/// A lock that was waited for brings no row: the view is of before the wait, and what the lock was
/// waited for may have changed the row, or be older by then than snapshots are kept for.
#[test]
fn no_row_comes_with_a_lock_that_was_waited_for() {
    run(async {
        for commits in [true, false] {
            let (mut w, leaders) = apart(3);
            let db = w.until(open(w.store(leaders[0], 1))).await;
            prepare(&mut w, &db).await;
            let (mut d, s) = (session(&db, ReadCommitted), session(&db, ReadCommitted));
            let c = w.until(d.catalog()).await;
            let table = c.find("public", "t").unwrap().def.id;
            let mut k = Vec::new();
            key::begin(&mut k, DB, table, 0);
            assert!(key::find(&mut k, &[Datum::Int4(1)]).unwrap());
            w.until(d.ddl("create index i on t (b)")).await.unwrap();
            let view = s.txn.view().unwrap();
            let t = (table, TABLES);
            let mut ask = Box::pin(db.lock_table_and_read(
                &s.txn,
                t,
                LockMode::Share,
                (view, k.as_slice(), None),
            ));
            // It waits for as long as the other holds the lock.
            let (time, end) = (w.time.clone(), w.time.ms() + 200);
            w.until(poll_fn(|cx| {
                assert!(ask.as_mut().poll(cx).is_pending());
                match time.ms() < end {
                    true => Poll::Pending,
                    false => Poll::Ready(()),
                }
            }))
            .await;
            match commits {
                true => w.until(d.commit()).await,
                false => drop(d),
            }
            assert_eq!(w.until(ask).await.unwrap(), None, "commits: {commits}");
            w.until(s.commit()).await;
        }
    });
}

/// Nor with one granted at once when the view is of before all that the leader knows: the statement
/// takes a new view, where it would fail with this one.
#[test]
fn no_row_comes_in_a_view_that_is_too_old() {
    run(async {
        let (mut w, leaders) = apart(3);
        let db = w.until(open(w.store(leaders[0], 1))).await;
        prepare(&mut w, &db).await;
        let mut s = session(&db, ReadCommitted);
        let c = w.until(s.catalog()).await;
        let table = c.find("public", "t").unwrap().def.id;
        let mut k = Vec::new();
        key::begin(&mut k, DB, table, 0);
        assert!(key::find(&mut k, &[Datum::Int4(1)]).unwrap());
        let ask = async |view| {
            let row = (view, k.as_slice(), None);
            let both = db.lock_table_and_read(&s.txn, (table, TABLES), LockMode::Share, row);
            both.await.unwrap()
        };
        let before = s.txn.view().unwrap();
        let mut other = session(&db, ReadCommitted);
        w.until(other.insert("t", &row(2))).await;
        w.until(other.commit()).await;
        // A new leader does not know which rows a commit of before it moved.
        w.crash(leaders[1]);
        assert_ne!(w.elect(TABLES), leaders[1]);
        w.run(Duration::from_millis(500));
        assert_eq!(w.until(ask(before)).await, None);
        s.txn.statement().unwrap();
        let there = w.until(ask(s.txn.view().unwrap())).await;
        assert!(there.unwrap().is_some());
        w.until(s.commit()).await;
    });
}

#[test]
fn a_filled_table_lies_where_it_says_and_a_search_index_with_the_catalog() {
    run(async {
        let (mut w, table) = (World::new(1, 3, 3), "create table t (v vector(3))");
        w.settings.txn.several_groups = true;
        w.start_all();
        let (home, _) = (w.elect(1), w.elect(TABLES));
        let mut s = session(&w.until(open(w.store(home, 1))).await, ReadCommitted);
        let filled = "create table f with (pscale.group = 2) as select 1 as a";
        for sql in [&format!("{table} with (pscale.group = 2)"), filled] {
            w.until(s.ddl(sql)).await.unwrap();
        }
        let made = w.until(s.ddl("create index on t using ivfflat (v)"));
        assert_eq!(session::code(made.await).0, "0A000");
        let seen = w.until(s.try_catalog()).await.unwrap();
        assert_eq!(seen.find("public", "f").unwrap().group, TABLES);
    });
}
