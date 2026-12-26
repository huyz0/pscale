//! AC-96: writers of a table that is divided over three groups, and definitions of it and of its partitions,
//! at random, with leaders that die. No row is in a partition that it does not belong to, none is lost that a
//! client was told of, and every index has all rows.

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

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::task::{Context, Waker};

use pscale_catalog::{Database, Error, Groups, Unnamed, key};
use pscale_exec::types::Datum;
use pscale_sim::Entropy;
use pscale_store::{Ended, Store, StoreError};
use pscale_txn::Isolation::{self, ReadCommitted, RepeatableRead};
use pscale_txn::{LockMode, TxnError};
use session::common::run;
use session::{Session, common, through};
use spanning::{DB, apart, start};

const PARTS: u32 = 4;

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

/// Which partition row `a` is to be in.
fn share_of(a: i32) -> u32 {
    (pscale_exec::divide::hash([&row(a)[0]]).unwrap() % u64::from(PARTS)) as u32
}

fn part(r: u32) -> String {
    format!("create table t{r} partition of t for values with (modulus {PARTS}, remainder {r})")
}

fn attach(r: u32) -> String {
    let of = format!("with (modulus {PARTS}, remainder {r})");
    format!("alter table t attach partition t{r} for values {of}")
}

/// What became of the transactions: of each row whether it is there, none if nobody heard; and how the
/// others failed.
#[derive(Default)]
struct Told {
    rows: BTreeMap<i32, Option<bool>>,
    /// Definitions made.
    made: usize,
    failed: BTreeMap<String, usize>,
}

type All = Rc<RefCell<Told>>;

fn code(e: &Error) -> String {
    match e {
        Error::Sql(e) => e.code.to_string(),
        Error::Violation(v) => v.error.code.to_string(),
        Error::Store(e) => e.sqlstate().into(),
    }
}

/// Inserts a row into the table as the gateway does with one whose partition it had not foreseen; false if
/// there is no partition for it.
async fn insert(s: &mut Session, a: i32) -> Result<bool, Error> {
    let c = s.try_catalog().await?;
    let t = c.find("public", "t").unwrap();
    let divided = t.def.divided.as_deref().unwrap();
    let Some(at) = divided.find(&row(a)).unwrap() else {
        return Ok(false);
    };
    let p = c.by_id(divided.parts[at]).unwrap();
    let of = (p.def.id, p.group);
    let (db, version) = (Arc::clone(&s.db), c.committed());
    if !(db.lock_part(&s.txn, of, LockMode::Share, version)).await? {
        return Err(StoreError::Txn(TxnError::SerializationFailure).into());
    }
    // With the indexes of the catalog that it has.
    s.put(p, &row(a)).await.map(|()| true)
}

async fn writes(db: Arc<Database>, told: All, mut r: Entropy, from: i32) {
    for n in 0..6 {
        let iso = if r.below(2) == 0 {
            ReadCommitted
        } else {
            RepeatableRead
        };
        let mut s = session(&db, iso);
        let rows: Vec<i32> = (0..1 + r.below(3) as i32)
            .map(|i| from + n * 3 + i)
            .collect();
        // Until its commit is asked for it is not there, whatever happens.
        told.borrow_mut()
            .rows
            .extend(rows.iter().map(|a| (*a, Some(false))));
        let mut went = Ok(true);
        for a in &rows {
            if matches!(went, Ok(true)) {
                went = insert(&mut s, *a).await;
            }
        }
        let is = match went {
            Ok(true) => {
                told.borrow_mut()
                    .rows
                    .extend(rows.iter().map(|a| (*a, None)));
                match s.txn.commit().await {
                    Ok(e) => Some(e == Ended::Committed),
                    Err(StoreError::Unknown) => None,
                    Err(_) => Some(false),
                }
            }
            Ok(false) => {
                s.undo();
                Some(false)
            }
            Err(e) => {
                *told.borrow_mut().failed.entry(code(&e)).or_default() += 1;
                s.undo();
                Some(false)
            }
        };
        told.borrow_mut().rows.extend(rows.iter().map(|a| (*a, is)));
    }
}

async fn defines(db: Arc<Database>, told: All, mut r: Entropy, me: u64) {
    for n in 0..4 {
        let mut s = session(&db, ReadCommitted);
        let sql = match r.below(8) {
            0 => format!("create index i{me}{n} on t (b)"),
            1 => format!("create index j{me}{n} on t{} (b)", r.below(3)),
            // One that writers may have found missing.
            2 => part(3),
            3 => "drop table t3".to_string(),
            // A table of its own for a while, or for good.
            4 | 5 => format!("alter table t detach partition t{}", r.below(4)),
            6 => attach(r.below(4) as u32),
            _ => format!("alter table t add constraint c{me}{n} check (a < 100000)"),
        };
        let made = match s.ddl(&sql).await {
            Ok(_) => s.txn.commit().await.map_err(Error::from),
            Err(e) => {
                s.undo();
                Err(e)
            }
        };
        let mut told = told.borrow_mut();
        match made {
            Ok(Ended::Committed) => told.made += 1,
            Ok(_) => {}
            Err(e) => *told.failed.entry(code(&e)).or_default() += 1,
        }
    }
}

/// One schedule, in which the leader of `lost` dies after some steps.
async fn one(seed: u64, lost: Option<u64>) -> Told {
    let mut r = Entropy::new(seed);
    let (mut w, leaders) = apart(3);
    let db = w.until(open(w.store(leaders[0], 1))).await;
    let mut s = session(&db, ReadCommitted);
    let made = async {
        s.ddl("create table t (a int primary key, b int) partition by hash (a)")
            .await
            .unwrap();
        for r in 0..PARTS - 1 {
            s.ddl(&part(r)).await.unwrap();
        }
        s.commit().await;
    };
    w.until(made).await;
    let told = All::default();
    let mut all: Vec<Pin<Box<dyn Future<Output = ()>>>> = Vec::new();
    for i in 0..4 {
        let r = Entropy::new(seed * 100 + i);
        all.push(Box::pin(writes(
            db.clone(),
            told.clone(),
            r,
            i as i32 * 1000,
        )));
    }
    for i in 0..2 {
        let r = Entropy::new(seed * 100 + 50 + i);
        all.push(Box::pin(defines(db.clone(), told.clone(), r, i)));
    }
    drop(db);
    let after = lost.map(|g| (g, r.below(400)));
    let mut cx = Context::from_waker(Waker::noop());
    let mut step = 0;
    while !all.is_empty() {
        assert!(step < 400_000, "somebody waits for ever: {seed} {lost:?}");
        if let Some((g, after)) = after {
            let node = leaders[g as usize - 1];
            if step == after {
                if g == 1 {
                    // With the catalog's leader go the sessions.
                    all.clear();
                }
                w.crash(node);
            }
            if step == after + 40 {
                w.start(node);
            }
        }
        all.retain_mut(|s| s.as_mut().poll(&mut cx).is_pending());
        w.step();
        step += 1;
        tokio::task::yield_now().await;
    }
    if let Some((g, after)) = after
        && (after + 1..=after + 40).contains(&step)
    {
        w.start(leaders[g as usize - 1]);
    }
    let home = w.elect(1);
    for g in 2..=3 {
        w.elect(g);
    }
    let db = w.until(open(w.store(home, 1))).await;
    let mut s = session(&db, ReadCommitted);
    let told = told.take();
    let checked = async {
        let c = s.catalog().await;
        let t = c.find("public", "t").unwrap();
        let divided = t.def.divided.as_deref().unwrap();
        let mut there = BTreeSet::new();
        for r in 0..PARTS {
            // One that was detached keeps its rows.
            let Some(p) = c.find("public", &format!("t{r}")) else {
                assert_eq!(r, 3, "{seed} {lost:?}");
                continue;
            };
            let id = &p.def.id;
            assert_eq!(
                p.part.is_some(),
                divided.parts.contains(id),
                "{seed} {lost:?}"
            );
            let rows = through(&s, *id, 0, p.group).await;
            for i in &p.indexes {
                let mut led_to = through(&s, *id, i.id, p.group).await;
                led_to.sort();
                assert_eq!(led_to, rows, "{seed} {lost:?}: {}", i.name);
            }
            for a in told.rows.keys() {
                let mut k = Vec::new();
                key::begin(&mut k, DB, *id, 0);
                assert!(key::find(&mut k, &[Datum::Int4(*a)]).unwrap());
                if rows.contains(&k) {
                    assert_eq!(share_of(*a), r, "{seed}: {a}");
                    there.insert(*a);
                }
            }
        }
        for (a, is) in &told.rows {
            // The fourth partition comes and goes, with its rows.
            let last = share_of(*a) == 3;
            let ok = match is {
                Some(true) => last || there.contains(a),
                Some(false) => !there.contains(a),
                None => true,
            };
            assert!(ok, "{seed} {lost:?}: row {a} was told {is:?}");
        }
        // Nobody holds a lock.
        s.ddl("drop table t").await.unwrap();
        s.ddl("drop table if exists t0, t1, t2, t3").await.unwrap();
        assert_eq!(s.txn.commit().await, Ok(Ended::Committed));
    };
    w.until(checked).await;
    told
}

#[test]
fn rows_and_definitions_agree_whoever_dies() {
    let (mut rows, mut made, mut failed) = (0, 0, BTreeMap::<String, usize>::new());
    for seed in 0..96 {
        let lost = [None, Some(1), Some(2), Some(3)][(seed % 4) as usize];
        let told = run(one(seed, lost));
        rows += told.rows.values().filter(|r| **r == Some(true)).count();
        made += told.made;
        for (code, n) in told.failed {
            *failed.entry(code).or_default() += n;
        }
    }
    let seen = format!("{rows} rows, {made} definitions, {failed:?}");
    assert!(rows > 1000 && made > 200, "{seen}");
    assert!(failed.contains_key("40001"), "{seen}");
    assert!(!failed.contains_key("40P01"), "{seen}");
}
