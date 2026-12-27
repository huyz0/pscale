//! A database that is opened again in one term, as after it was closed because nobody used it.

mod session;

use std::sync::{Arc, Mutex};

use pscale_catalog::{Database, Directory, OwnNumbers, Table, key};
use pscale_exec::types::Datum;
use pscale_store::{Store, Txn};
use pscale_txn::Isolation::ReadCommitted;
use pscale_txn::LockMode;
use session::common::{self, Disk, Pinned, begin, open, poll, run};
use session::{Session, define};

/// AC-744: a client leaves while its commit is on its way to the disk. Nothing holds the database then, so
/// it may be closed; who opens it next must know the ids that this commit takes.
#[test]
fn an_opening_knows_the_ids_of_a_commit_under_way() {
    run(async {
        let disk = Disk::default();
        let store = open(&disk);
        let dir = Directory::open(store.clone()).await.unwrap();
        let id = dir.create("d", false, |_| 1).await.unwrap().id;
        let db = Arc::new(Database::open(store.clone(), id).await.unwrap());
        define(&db, &["create table before (a int)"]).await;
        let mut leaves = Session::new(&db, ReadCommitted);
        let sql = "create table left_behind (a int unique, b serial)";
        leaves.ddl(sql).await.unwrap();
        let Session { txn, .. } = leaves;
        drop(db);

        // Another session writes to the disk while the commit is made and its client goes.
        type Opening = Pinned<Result<Database, pscale_catalog::Error>>;
        let opening = Arc::<Mutex<Option<Opening>>>::default();
        let begun = Arc::clone(&opening);
        let mut left: Option<Txn> = Some(txn);
        let from = store.clone();
        disk.0.lock().unwrap().during_sync = Some(Box::new(move || {
            let Some(txn) = left.take() else { return };
            let mut commit: Pinned<_> = Box::pin(async move { txn.commit().await });
            assert!(poll(&mut commit).is_none(), "somebody else writes");
            drop(commit);
            let mut open: Opening = Box::pin(Database::open(from.clone(), id));
            if let Some(done) = poll(&mut open) {
                open = Box::pin(async { done });
            }
            *begun.lock().unwrap() = Some(open);
        }));
        let other = begin(&store, ReadCommitted);
        other.write(&common::key("a"), Some(b"1")).unwrap();
        other.commit().await.unwrap();
        disk.0.lock().unwrap().during_sync = None;

        let open = opening.lock().unwrap().take().expect("it was begun");
        // The clock's thread sees to a commit whose session is gone.
        store.tick().unwrap();
        let db = Arc::new(open.await.unwrap());
        define(&db, &["create table after (a int unique, b serial)"]).await;
        let seen = db.last_committed().await.unwrap();
        let mut ids: Vec<u32> = seen.sequences().map(|s| s.id).collect();
        for t in seen.tables() {
            ids.push(t.def.id);
            ids.extend(t.indexes.iter().map(|i| i.id));
        }
        assert_eq!(ids.len(), 3 + 2 + 2, "{ids:?}");
        ids.sort_unstable();
        assert!(ids.is_sorted_by(|a, b| a < b), "given twice: {ids:?}");
    });
}

/// AC-803: a client leaves while its commit is on its way to the disk, and the database stays open: the ids that
/// the commit takes are not given out again, though nobody was told that it was made.
#[test]
fn ids_of_a_commit_whose_client_is_gone_stay_taken() {
    run(async {
        let disk = Disk::default();
        let store = open(&disk);
        let dir = Directory::open(store.clone()).await.unwrap();
        let id = dir.create("d", false, |_| 1).await.unwrap().id;
        let db = Arc::new(Database::open(store.clone(), id).await.unwrap());
        let mut leaves = Session::new(&db, ReadCommitted);
        let sql = "create table left_behind (a int unique, b serial)";
        leaves.ddl(sql).await.unwrap();
        let mut left: Option<Txn> = Some(leaves.txn);
        disk.0.lock().unwrap().during_sync = Some(Box::new(move || {
            let Some(txn) = left.take() else { return };
            let mut commit: Pinned<_> = Box::pin(async move { txn.commit().await });
            assert!(poll(&mut commit).is_none(), "somebody else writes");
        }));
        let other = begin(&store, ReadCommitted);
        other.write(&common::key("a"), Some(b"1")).unwrap();
        other.commit().await.unwrap();
        disk.0.lock().unwrap().during_sync = None;
        store.tick().unwrap();

        let mut fails = Session::new(&db, ReadCommitted);
        fails.ddl("create table fails (a int)").await.unwrap();
        fails.undo();
        define(&db, &["create table after (a int unique, b serial)"]).await;
        let seen = db.last_committed().await.unwrap();
        let ids: Vec<u32> = seen.tables().map(|t| t.def.id).collect();
        assert_eq!(ids.len(), 2);
        let last = |t: &Table| t.indexes.iter().map(|i| i.id).max().unwrap();
        let first = seen.tables().next().unwrap();
        assert!(ids[1] > last(first) && ids[1] > seen.sequences().next().unwrap().storage);
    });
}

/// The stored table with how far sequences are.
const STATES: u32 = 12;

/// Takes `n` numbers of sequence `s`.
async fn take(db: &Database, n: usize) -> Vec<i64> {
    let seen = db.last_committed().await.unwrap();
    let s = seen.sequences().next().unwrap();
    let (own, mut out) = (OwnNumbers::default(), Vec::new());
    if !db.numbers_at_hand(s, &own, n, &mut out).unwrap() {
        let left = n - out.len();
        assert!(db.next_numbers(s, &own, left, &mut out).await.unwrap());
    }
    out
}

async fn with_sequence(disk: &Disk) -> (Store, u64) {
    let store = open(disk);
    let dir = Directory::open(store.clone()).await.unwrap();
    let id = dir.create("d", false, |_| 1).await.unwrap().id;
    let db = Arc::new(Database::open(store.clone(), id).await.unwrap());
    define(&db, &["create sequence s"]).await;
    (store, id)
}

/// AC-749: who opens the database next goes on where it was, and so does who has it still.
#[test]
fn numbers_given_back_are_given_out_again() {
    run(async {
        let (store, id) = with_sequence(&Disk::default()).await;
        let db = Database::open(store.clone(), id).await.unwrap();
        assert!(!db.has_numbers());
        assert_eq!(take(&db, 2).await, [1, 2]);
        assert!(db.has_numbers());
        db.give_back_numbers().await.unwrap();
        assert!(!db.has_numbers());
        assert_eq!(take(&db, 1).await, [3]);
        db.give_back_numbers().await.unwrap();
        let db = Database::open(store, id).await.unwrap();
        assert_eq!(take(&db, 2).await, [4, 5]);
    });
}

/// AC-749: numbers that could not be given back are skipped, and never given twice.
#[test]
fn numbers_not_given_back_are_skipped() {
    run(async {
        let disk = Disk::default();
        let (store, id) = with_sequence(&disk).await;
        let db = Database::open(store.clone(), id).await.unwrap();
        assert_eq!(take(&db, 1).await, [1]);
        // Somebody has the row: they stay where they are.
        let sequence = db.last_committed().await.unwrap();
        let storage = sequence.sequences().next().unwrap().storage;
        let other = begin(&store, ReadCommitted);
        let mut row = Vec::new();
        key::begin(&mut row, id, STATES, 0);
        key::push(&mut row, &Datum::Int8(storage.into())).unwrap();
        assert!(other.try_lock_object(&row, LockMode::Update).await.unwrap());
        db.give_back_numbers().await.unwrap();
        assert!(db.has_numbers());
        assert_eq!(take(&db, 1).await, [2]);
        other.rollback();
        // Given up at its commit, which another holds up.
        let mut back: Option<Pinned<_>> = Some(Box::pin(async move {
            db.give_back_numbers().await.unwrap();
        }));
        let polled = Arc::<Mutex<bool>>::default();
        let seen = Arc::clone(&polled);
        disk.0.lock().unwrap().during_sync = Some(Box::new(move || {
            let Some(mut back) = back.take() else { return };
            *seen.lock().unwrap() = poll(&mut back).is_none();
        }));
        let other = begin(&store, ReadCommitted);
        other.write(&common::key("a"), Some(b"1")).unwrap();
        other.commit().await.unwrap();
        disk.0.lock().unwrap().during_sync = None;
        assert!(*polled.lock().unwrap(), "somebody else writes");
        store.tick().unwrap();
        let db = Database::open(store, id).await.unwrap();
        let next = take(&db, 1).await[0];
        assert!(next == 3 || next > 32, "{next}");
    });
}
