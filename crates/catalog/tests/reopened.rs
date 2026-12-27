//! A database that is opened again in one term, as after it was closed because nobody used it.

mod session;

use std::sync::{Arc, Mutex};

use pscale_catalog::{Database, Directory};
use pscale_store::Txn;
use pscale_txn::Isolation::ReadCommitted;
use session::common::{Disk, Pinned, begin, key, open, poll, run};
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
        other.write(&key("a"), Some(b"1")).unwrap();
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
