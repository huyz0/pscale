//! A node started from a copy of another's log, or from its own as it was once: the files the
//! other wrote since hold none of the rows that this one commits, though the log indexes say so.
//! It must refuse them, never let go of a row for them.

#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod common;

use std::time::Duration;

use cell::{Cell, small};
use common::{begin, key, run};
use pscale_store::{Keys, Settings, Store, StoreError};
use pscale_txn::Isolation::ReadCommitted;

async fn put(s: &Store, k: &str) {
    let t = begin(s, ReadCommitted);
    t.write(&key(k), Some(k.as_bytes())).unwrap();
    t.commit().await.unwrap();
}

async fn has(s: &Store, k: &str) -> Result<bool, StoreError> {
    let t = begin(s, ReadCommitted);
    let v = t.view()?;
    t.read(v, &key(k), |v| v.is_some()).await
}

/// One round of work on files, whatever memory holds, and none held back by an earlier failure.
async fn fold(c: &Cell, s: &Store) -> Result<(), String> {
    c.clock.jump(Duration::from_secs(16 * 60));
    s.maintain().await.map_err(|e| e.to_string())
}

const FOREIGN: &str = "a manifest with a fold that is not in the log";

#[test]
fn an_older_copy_of_the_log_refuses_the_files_written_since() {
    run(async {
        let mut cell = Cell::default();
        let s = cell.open(small());
        put(&s, "both").await;
        fold(&cell, &s).await.unwrap();
        let mut old = cell.copied();
        for i in 0..40 {
            put(&s, &format!("lost {i}")).await;
        }
        fold(&cell, &s).await.unwrap();
        drop(s);

        let s = old.open(small());
        let e = has(&s, "neither").await.unwrap_err();
        assert_eq!(e.sqlstate(), "58030");
        assert!(e.to_string().contains("a copy of this one's log"), "{e}");
        // More commits than the lost ones, so that its log passes the other's fold.
        for i in 0..60 {
            put(&s, &format!("new {i}")).await;
        }
        for _ in 0..3 {
            assert_eq!(fold(&old, &s).await.unwrap_err(), FOREIGN);
        }
        // Memory and the log still have what was acknowledged.
        assert!(has(&s, "new 0").await.unwrap());
        drop(s);
        let s = old.open(small());
        assert!(has(&s, "new 0").await.unwrap());
    });
}

#[test]
fn of_two_nodes_with_one_log_the_second_to_fold_is_refused() {
    run(async {
        let mut a = Cell::default();
        let s = a.open(small());
        put(&s, "both").await;
        fold(&a, &s).await.unwrap();
        drop(s);
        let mut b = a.copied();
        // Both lead in the same term, and both know the files as they are.
        let (s, t) = (a.open(small()), b.open(small()));
        assert!(has(&s, "both").await.unwrap() && has(&t, "both").await.unwrap());
        put(&s, "first").await;
        put(&t, "second").await;
        fold(&a, &s).await.unwrap();
        for _ in 0..2 {
            assert_eq!(fold(&b, &t).await.unwrap_err(), FOREIGN);
            assert!(has(&t, "second").await.unwrap(), "still in memory");
        }
        put(&s, "third").await;
        fold(&a, &s).await.unwrap();
        for k in ["both", "first", "third"] {
            assert!(has(&s, k).await.unwrap(), "{k}");
        }
    });
}

#[test]
fn a_log_that_goes_with_files_does_not_open_without() {
    run(async {
        let mut cell = Cell::default();
        let s = cell.open(small());
        put(&s, "row").await;
        fold(&cell, &s).await.unwrap();
        drop(s);
        let keys = Keys::new(common::Seeded(pscale_sim::Entropy::new(9)));
        let opened = Store::open(
            cell.disk.clone(),
            keys,
            cell.clock.clone(),
            Settings::default(),
        );
        let e = opened.err().map(|e| format!("{e:?}"));
        assert!(
            e.as_ref()
                .is_some_and(|e| e.contains("files that were not given")),
            "{e:?}"
        );
    });
}
