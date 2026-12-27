//! The steps of `CREATE INDEX CONCURRENTLY` in a database spread over groups: what others write between two of
//! its messages, merges that are late where the table is, and memory that is full there. Time is the world's: a
//! step is a millisecond.

#[path = "../../store/tests/common/files.rs"]
#[allow(dead_code)]
mod cell;
#[path = "../../store/tests/cluster/mod.rs"]
mod cluster;
mod session;
#[path = "../../store/tests/spanning/mod.rs"]
mod spanning;

use std::future::{Future, poll_fn};
use std::pin::pin;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use cell::{Cell, small};
use cluster::World;
use pscale_blob::Transport;
use pscale_catalog::{Building, Database, Error, Groups, Unnamed, entry};
use pscale_exec::memory::MemoryBudget;
use pscale_exec::row::encode;
use pscale_exec::scalar::Style;
use pscale_exec::types::Datum;
use pscale_raft::NodeId;
use pscale_sql::parse::parse;
use pscale_sql::utility::{CreateIndex, Utility, utility};
use pscale_store::Store;
use pscale_txn::Isolation::ReadCommitted;
use pscale_txn::{LockMode, RowOp, RowOps};
use session::common::{self, run};
use session::{Session, path, through};
use spanning::{DB, begun, start};

/// The group of `t`.
const GROUP: u64 = 2;
const MIB: usize = 1 << 20;

fn session(db: &Arc<Database>) -> Session {
    Session::over(db, start(db.store(), DB, ReadCommitted), ReadCommitted)
}

/// Runs `f` while time goes on, for so many milliseconds at most: what it gave, and how long it took.
async fn within<T>(
    w: &mut World,
    f: &mut (impl Future<Output = T> + Unpin),
    ms: u32,
) -> (Option<T>, u32) {
    for n in 0..ms {
        let done = poll_fn(|cx| Poll::Ready(std::pin::Pin::new(&mut *f).poll(cx))).await;
        if let Poll::Ready(r) = done {
            return (Some(r), n);
        }
        w.step();
        tokio::time::advance(Duration::from_millis(1)).await;
    }
    (None, ms)
}

async fn done<T>(w: &mut World, f: impl Future<Output = T>) -> T {
    let mut f = Box::pin(f);
    within(w, &mut f, 200_000).await.0.expect("it ends")
}

/// A world where another node than the home group's leads the group of `t`, or the same one.
fn world(away: bool, more: impl Fn(&mut World)) -> (World, Vec<NodeId>) {
    let all = (0..200).map(|seed| {
        let mut w = World::new(seed, 3, 2);
        more(&mut w);
        begun(w)
    });
    let mut all = all.filter(|(_, l)| (l[0] != l[1]) == away);
    all.next().expect("such a seed")
}

/// The database, with an empty `t`.
async fn open(w: &mut World, leaders: &[NodeId]) -> Arc<Database> {
    let groups = Groups {
        all: vec![1, 2],
        unnamed: Unnamed::Home,
    };
    let home = w.store(leaders[0], 1);
    let db = done(w, Database::open_among(home, DB, groups)).await;
    let db = Arc::new(db.unwrap());
    let mut s = session(&db);
    let made = async {
        for t in ["j", "t"] {
            let sql = format!(
                "create table {t} (a int primary key, b int) with (pscale.group = {GROUP})"
            );
            s.ddl(&sql).await.unwrap();
        }
        s.commit().await;
    };
    done(w, made).await;
    db
}

fn row(a: i32) -> [Datum; 2] {
    [Datum::Int4(a), Datum::Int4(a.wrapping_mul(7919) % 10_007)]
}

/// Writes rows into `table`, and keeps up what indexes it has.
async fn put(db: &Arc<Database>, table: &str, rows: &[[Datum; 2]]) {
    let mut s = session(db);
    let c = s.catalog().await;
    let t = c.find("public", table).unwrap();
    s.db.lock_table(&s.txn, (t.def.id, GROUP), LockMode::Share)
        .await
        .unwrap();
    let c = s.catalog().await;
    let t = c.find("public", table).unwrap();
    let at = s.txn.at(GROUP).await.unwrap();
    let view = s.txn.view().unwrap();
    let (mut own, mut key, mut value) = (vec![], vec![], vec![]);
    let mut ops = RowOps::default();
    for row in rows {
        own.clear();
        entry::row_key(&mut own, DB, &t.rows, row).unwrap();
        value.clear();
        encode(row, &t.rows.columns, &mut value).unwrap();
        ops.push(RowOp::Put(&own, &value));
        for i in &t.indexes {
            entry::index_entry(&mut key, &mut value, DB, &t.rows, i, row, &own).unwrap();
            ops.push(RowOp::Put(&key, &value));
        }
    }
    let (n, r) = at.run_rows(view, &ops, 0).await;
    r.unwrap();
    assert_eq!(n, ops.len());
    s.commit().await;
}

/// `UPDATE t SET b = .. WHERE a = ..`, as a statement does it.
async fn change(db: &Arc<Database>, from: [Datum; 2], to: [Datum; 2]) {
    let mut s = session(db);
    let id = s.catalog().await.find("public", "t").unwrap().def.id;
    db.lock_table(&s.txn, (id, GROUP), LockMode::Share)
        .await
        .unwrap();
    let c = s.catalog().await;
    let t = c.by_id(id).unwrap();
    let at = s.txn.at(GROUP).await.unwrap();
    let (mut own, mut key, mut value) = (vec![], vec![], vec![]);
    entry::row_key(&mut own, DB, &t.rows, &from).unwrap();
    let view = s.txn.view().unwrap();
    at.lock_current(view, &own, LockMode::NoKeyUpdate)
        .await
        .unwrap();
    encode(&to, &t.rows.columns, &mut value).unwrap();
    at.write(&own, Some(&value)).await.unwrap();
    for i in &t.indexes {
        entry::index_entry(&mut key, &mut value, DB, &t.rows, i, &from, &own).unwrap();
        at.write(&key, None).await.unwrap();
        entry::index_entry(&mut key, &mut value, DB, &t.rows, i, &to, &own).unwrap();
        at.write(&key, Some(&value)).await.unwrap();
    }
    s.commit().await;
}

fn index(name: &str) -> CreateIndex {
    let sql = format!("create index concurrently {name} on t (b)");
    match utility(&parse(&sql, true).unwrap()[0], &sql).unwrap() {
        Some(Utility::CreateIndex(c)) => *c,
        other => panic!("{other:?}"),
    }
}

/// Builds an index with so many bytes to sort in.
async fn build(db: &Arc<Database>, name: &str, bytes: usize) -> Result<(), Error> {
    build_within(db, name, bytes, None).await
}

/// The same with a `lock_timeout`.
async fn build_within(
    db: &Arc<Database>,
    name: &str,
    bytes: usize,
    limit: Option<Duration>,
) -> Result<(), Error> {
    let (c, path, memory) = (index(name), path(), MemoryBudget::new(bytes));
    let by = Building {
        memory: &memory,
        style: <&Style>::default(),
    };
    let built = db.create_index_online(&c, &path, (by, limit)).await?;
    assert!(built.is_some_and(|notice| notice.is_none()));
    Ok(())
}

/// That each of `t`'s indexes has an entry for each of its `rows` rows, and no other.
async fn check(db: &Arc<Database>, rows: usize, what: &str) {
    let mut s = session(db);
    let c = s.catalog().await;
    let t = c.find("public", "t").unwrap();
    assert!(t.unready.is_empty());
    let own = through(&s, t.def.id, 0, GROUP).await;
    assert_eq!(own.len(), rows);
    for i in &t.indexes {
        let mut led_to = through(&s, t.def.id, i.id, GROUP).await;
        led_to.sort();
        assert!(led_to == own, "{what}: {} of {rows}", led_to.len());
    }
}

/// AC-660, AC-667: a row that changes at any moment of a build has the entry of its last value alone, wherever
/// the group of the table is led, and also if what the build asked for then is answered only later.
#[test]
fn a_row_may_change_between_any_two_messages_of_a_build() {
    run(async {
        tokio::time::pause();
        for (away, stands) in [(true, 0), (true, 100), (false, 0)] {
            let mut before = 0;
            for after in 0..200 {
                let (mut w, leaders) = world(away, |_| {});
                let db = open(&mut w, &leaders).await;
                let rows: Vec<_> = (0..20).map(row).collect();
                done(&mut w, put(&db, "t", &rows)).await;
                let mut built = Box::pin(build(&db, "i", MIB));
                if within(&mut w, &mut built, after).await.0.is_some() {
                    break;
                }
                before += 1;
                w.starve_parts(stands);
                let changed = change(&db, row(7), [Datum::Int4(7), Datum::Int4(-1)]);
                let both = async { tokio::join!(built, changed).0 };
                done(&mut w, both).await.unwrap();
                done(&mut w, check(&db, 20, &format!("after {after} ms"))).await;
            }
            assert!((5..200).contains(&before), "{before} moments");
        }
    });
}

/// Files of a usual size, and merges that are late with four new ones.
fn with_files(w: &mut World) {
    let mut cell = Cell::default();
    cell.fold = pscale_fold::Settings::default();
    cell.fold.policy.l0_files_max = 4;
    cell.fold.policy.l0_merge_files = 4;
    cell.cache_bytes = 16 * MIB;
    (w.cell, w.settings) = (Some(cell), small());
}

const MANY: i32 = 30_000;

/// Gives `t` its rows, all of them in one file.
async fn fill(w: &mut World, db: &Arc<Database>, store: &Store) {
    let rows: Vec<_> = (0..MANY).map(row).collect();
    for some in rows.chunks(5_000) {
        done(w, put(db, "t", some)).await;
    }
    let _ = done(w, store.maintain()).await;
}

/// AC-661: steps grow while nobody writes, and wait where merges of the table's group are late, whoever leads it.
#[test]
fn a_build_waits_for_merges_that_are_late_where_its_table_is() {
    run(async {
        tokio::time::pause();
        for away in [true, false] {
            let (mut w, leaders) = world(away, with_files);
            let db = open(&mut w, &leaders).await;
            let store = w.store(leaders[1], GROUP);
            fill(&mut w, &db, &store).await;
            assert!(!store.merges_are_late());
            let mut quick = Box::pin(build(&db, "quick", 16 * MIB));
            let (built, took) = within(&mut w, &mut quick, 10_000).await;
            built.expect("it ends").unwrap();
            let objects = w.cell.as_ref().unwrap().objects.clone();
            for n in 0..10 {
                if store.merges_are_late() {
                    break;
                }
                let more: Vec<_> = (0..100).map(|a| row(n * 100 + a)).collect();
                done(&mut w, put(&db, "j", &more)).await;
                // No merge can read the files that there are.
                let files = objects.list("", None).await.unwrap().keys;
                let files = files.into_iter().filter(|k| k.as_str().contains("/sst/"));
                let files: Vec<_> = files.map(|k| (objects.peek(&k).unwrap(), k)).collect();
                for (_, k) in &files {
                    objects.poke(k, b"junk"[..].into());
                }
                let _ = done(&mut w, store.maintain()).await;
                for (good, k) in files {
                    objects.poke(&k, good);
                }
                w.run(Duration::from_secs(61));
            }
            assert!(store.merges_are_late());
            assert!(!w.store(leaders[0], 1).merges_are_late());
            let limit = Some(Duration::from_millis(100));
            let mut slow = Box::pin(build_within(&db, "slow", 16 * MIB, limit));
            let (built, waited) = within(&mut w, &mut slow, 10_000).await;
            built.expect("it ends").unwrap();
            assert!(waited >= took + 90, "{waited} ms, and {took} without");
            done(&mut w, check(&db, MANY as usize, "late")).await;
        }
    });
}

/// AC-661: a build whose entries fill the memory for new rows goes on once they are folded, as the table's
/// writers do. That is no wait for a lock, for which there is a limit.
#[test]
fn a_build_waits_for_memory_that_is_full() {
    run(async {
        tokio::time::pause();
        let (mut w, leaders) = world(true, |w| {
            with_files(w);
            w.settings.txn.memtable_max_bytes = 2 * MIB;
        });
        let db = open(&mut w, &leaders).await;
        let store = w.store(leaders[1], GROUP);
        fill(&mut w, &db, &store).await;
        let limit = Some(Duration::from_millis(300));
        let mut built = pin!(Box::pin(build_within(&db, "i", 16 * MIB, limit)));
        let (end, _) = within(&mut w, &mut *built, 5_000).await;
        assert!(end.is_none(), "memory was never full: {end:?}");
        assert!(store.memory_bytes().unwrap() > 2 * MIB);
        for _ in 0..100 {
            done(&mut w, store.maintain()).await.unwrap();
            if let (Some(end), _) = within(&mut w, &mut *built, 1_000).await {
                end.unwrap();
                return done(&mut w, check(&db, MANY as usize, "full")).await;
            }
        }
        panic!("it does not end");
    });
}

/// AC-660: what does not fit into the memory for sorting goes in with smaller steps, down to those that sort
/// nothing.
#[test]
fn a_build_needs_no_memory_to_sort_in() {
    run(async {
        tokio::time::pause();
        for bytes in [0, 1 << 10, 100 << 10] {
            let (mut w, leaders) = world(false, |_| {});
            let db = open(&mut w, &leaders).await;
            let rows: Vec<_> = (0..9_000).map(row).collect();
            done(&mut w, put(&db, "t", &rows)).await;
            done(&mut w, build(&db, "i", bytes)).await.unwrap();
            done(&mut w, check(&db, 9_000, &format!("{bytes} bytes"))).await;
        }
    });
}
