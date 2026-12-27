//! One session or a few on one thread: commits, reopening, waits, limits and failures.

mod common;

use std::ops::Bound::{Excluded, Included, Unbounded};
use std::time::Duration;

use common::{Disk, begin, begin_with, dump, key, open, open_with, run};
use pscale_sim::Entropy;
use pscale_store::{Chunk, Ended, Limits, Settings, Start, Store, StoreError};
use pscale_txn::Isolation::{ReadCommitted, RepeatableRead};
use pscale_txn::LockMode::{NoKeyUpdate, Share, Update};
use pscale_txn::{Current, Insert, TxnError};

async fn put(s: &Store, rows: &[(&str, &str)]) {
    let t = begin(s, ReadCommitted);
    for (k, v) in rows {
        t.write(&key(k), Some(v.as_bytes())).unwrap();
    }
    assert_eq!(t.commit().await, Ok(Ended::Committed));
}

fn rows(want: &[(&str, &str)]) -> Vec<(String, String)> {
    let own = |s: &str| s.to_string();
    want.iter().map(|(k, v)| (own(k), own(v))).collect()
}

#[test]
fn committed_rows_survive_a_reopen_and_others_do_not() {
    run(async {
        let disk = Disk::default();
        let s = open(&disk);
        put(&s, &[("a", "1"), ("b", "2")]).await;
        let dropped = begin(&s, ReadCommitted);
        dropped.write(&key("c"), Some(b"3")).unwrap();
        drop(dropped);
        let rolled_back = begin(&s, ReadCommitted);
        rolled_back.write(&key("a"), None).unwrap();
        rolled_back.rollback();
        let open_still = begin(&s, ReadCommitted);
        open_still.write(&key("d"), Some(b"4")).unwrap();
        assert_eq!(dump(&s).await, rows(&[("a", "1"), ("b", "2")]));
        disk.crash(&mut Entropy::new(1));
        for i in 0..3 {
            let s = open(&disk);
            assert_eq!(dump(&s).await[..2], rows(&[("a", "1"), ("b", "2")]));
            put(&s, &[(&format!("r{i}"), "x")]).await;
        }
        assert_eq!(dump(&open(&disk)).await.len(), 5);
    });
}

#[test]
fn a_commit_costs_one_sync_and_a_read_only_one_none() {
    run(async {
        let disk = Disk::default();
        let s = open(&disk);
        let before = disk.syncs();
        for _ in 0..5 {
            put(&s, &[("a", "1")]).await;
            assert_eq!(
                begin(&s, ReadCommitted).commit().await,
                Ok(Ended::Committed)
            );
        }
        for _ in 0..500 {
            s.tick().unwrap();
        }
        assert_eq!(disk.syncs() - before, 5, "and an idle store none");
    });
}

#[test]
fn a_waiter_goes_on_when_the_holder_ends() {
    run(async {
        let s = open(&Disk::default());
        put(&s, &[("a", "1")]).await;
        let (w, r) = (begin(&s, ReadCommitted), begin(&s, ReadCommitted));
        let view = r.view().unwrap();
        w.lock_object(&key("a"), Update).await.unwrap();
        w.write(&key("a"), Some(b"2")).unwrap();
        let a = key("a");
        let (got, ended) = tokio::join!(r.lock_current(view, &a, NoKeyUpdate), async {
            tokio::task::yield_now().await;
            w.commit().await
        });
        assert_eq!(ended, Ok(Ended::Committed));
        assert_eq!(got, Ok(Current::Changed(key("a").into())));
        let newest = r
            .read_latest(&key("a"), |v| v.map(<[u8]>::to_vec))
            .await
            .unwrap();
        assert_eq!(newest.unwrap(), b"2");
        let seen = r.read(view, &key("a"), |v| v.map(<[u8]>::to_vec)).await;
        assert_eq!(seen.unwrap().unwrap(), b"1");
    });
}

#[test]
fn a_view_taken_with_a_lock_has_what_the_lock_waited_for() {
    run(async {
        let s = open(&Disk::default());
        for (level, sees) in [(ReadCommitted, b"2"), (RepeatableRead, b"1")] {
            put(&s, &[("a", "1")]).await;
            let (w, r) = (begin(&s, ReadCommitted), begin(&s, level));
            r.view().unwrap();
            w.lock_object(b"object x", Update).await.unwrap();
            w.lock_object(&key("a"), Update).await.unwrap();
            w.write(&key("a"), Some(b"2")).unwrap();
            let lock = Start {
                lock: Some((b"object x", Share)),
                version_of: &key("a"),
            };
            let (view, ended) = tokio::join!(r.start(lock), async {
                tokio::task::yield_now().await;
                w.commit().await
            });
            assert_eq!(ended, Ok(Ended::Committed));
            let a = key("a");
            let seen = r.read(view.unwrap().view, &a, |v| v.map(<[u8]>::to_vec));
            assert_eq!(seen.await.unwrap().unwrap(), sees, "{level:?}");
            let mut late = Box::pin(lock_alone(&s));
            let blocked = tokio::time::timeout(Duration::from_millis(5), &mut late).await;
            assert!(blocked.is_err(), "the lock is held");
            r.rollback();
            late.await;
        }
    });
}

/// Locks the object of the test above alone, and ends.
async fn lock_alone(s: &Store) {
    let t = begin(s, ReadCommitted);
    t.lock_object(b"object x", Update).await.unwrap();
}

#[test]
fn a_deadlock_fails_the_waiter_that_looks_first() {
    run(async {
        let s = open(&Disk::default());
        let limits = |ms| Limits {
            deadlock: Duration::from_millis(ms),
            lock: None,
            session: None,
            prompt: false,
        };
        let a = begin_with(&s, ReadCommitted, limits(5)).unwrap();
        let b = begin_with(&s, ReadCommitted, limits(60_000)).unwrap();
        a.lock_object(b"x", Update).await.unwrap();
        b.lock_object(b"y", Update).await.unwrap();
        let (ra, rb) = tokio::join!(a.lock_object(b"y", Share), b.lock_object(b"x", Share));
        assert_eq!(ra, Err(StoreError::Txn(TxnError::Deadlock)));
        assert_eq!(rb, Ok(()), "the victim's locks went with it");
        assert_eq!(a.commit().await, Ok(Ended::RolledBack));
    });
}

#[test]
fn a_wait_past_the_deadlock_check_goes_on() {
    run(async {
        let s = open(&Disk::default());
        let quick = Limits {
            deadlock: Duration::from_millis(1),
            lock: None,
            session: None,
            prompt: false,
        };
        let (a, b) = (begin(&s, ReadCommitted), begin(&s, ReadCommitted));
        b.set_limits(quick);
        a.lock_object(b"x", Update).await.unwrap();
        let (got, ()) = tokio::join!(b.lock_object(b"x", Update), async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            a.rollback();
        });
        assert_eq!(got, Ok(()));
    });
}

#[test]
fn a_lock_timeout_fails_the_statement_and_leaves_the_queue() {
    run(async {
        let s = open(&Disk::default());
        let limits = Limits {
            lock: Some(Duration::from_millis(5)),
            ..Limits::default()
        };
        let a = begin(&s, ReadCommitted);
        let b = begin_with(&s, ReadCommitted, limits).unwrap();
        let c = begin(&s, ReadCommitted);
        a.lock_object(b"x", Share).await.unwrap();
        let save = b.savepoint().unwrap();
        let (rb, rc) = tokio::join!(b.lock_object(b"x", Update), async {
            tokio::task::yield_now().await;
            c.lock_object(b"x", Share).await
        });
        let err = rb.unwrap_err();
        assert_eq!((err, err.sqlstate()), (StoreError::LockTimeout, "55P03"));
        assert_eq!(rc, Ok(()), "it waited only behind b");
        assert_eq!(
            b.statement(),
            Err(StoreError::Txn(TxnError::InFailedTransaction))
        );
        b.rollback_to(save).unwrap();
        b.release(save).unwrap();
        assert_eq!(b.commit().await, Ok(Ended::Committed));
    });
}

#[test]
fn a_wait_given_up_leaves_the_queue_once_the_statement_fails() {
    run(async {
        let s = open(&Disk::default());
        let [a, b, c] = [(); 3].map(|()| begin(&s, ReadCommitted));
        a.lock_object(b"x", Share).await.unwrap();
        let give_up = Duration::from_millis(1);
        let cancelled = tokio::time::timeout(give_up, b.lock_object(b"x", Update)).await;
        assert!(cancelled.is_err());
        b.fail_statement().unwrap();
        c.lock_object(b"x", Share).await.unwrap();
    });
}

#[test]
fn a_scan_goes_chunk_by_chunk_and_keeps_its_view() {
    run(async {
        let s = open(&Disk::default());
        let names: Vec<String> = (0..2500).map(|i| format!("{i:05}")).collect();
        put(&s, &names.iter().map(|k| (&**k, "v")).collect::<Vec<_>>()).await;
        let t = begin(&s, ReadCommitted);
        let pin = t.pin(t.view().unwrap()).unwrap();
        let (from, to) = (key("00001"), key("02400"));
        let mut c = Chunk::new();
        let mut got = Vec::new();
        for call in 0.. {
            t.scan(pin.view(), Excluded(&from), Excluded(&to), &mut c)
                .await
                .unwrap();
            got.extend((0..c.len()).map(|i| c.row(i).0.to_vec()));
            if !c.more() {
                assert_eq!(call, 2);
                break;
            }
            // Neither its own writes nor another's commit appear in it.
            t.write(&key("02000"), None).unwrap();
            put(&s, &[("01999x", "new")]).await;
            t.statement().unwrap();
        }
        let want: Vec<Vec<u8>> = names[2..2400].iter().map(|k| key(k)).collect();
        assert_eq!(got, want);
        c.restart();
        assert!(c.is_empty() && !c.more());
        t.scan_latest(Included(&key("01999")), Unbounded, &mut c)
            .await
            .unwrap();
        assert_eq!(c.row(1), (&key("01999x")[..], &b"new"[..]));
        assert_eq!(c.row(2).0, key("02001"));
        let (now, then) = (t.view().unwrap(), pin.view());
        let version = |v| {
            let t = &t;
            async move { t.version_at(v, &key("01999x")).await.unwrap() }
        };
        assert!(version(now).await > version(then).await);
        assert_eq!(
            t.newest_version(&key("01999x")).await,
            Ok(version(now).await)
        );
    });
}

#[test]
fn values_larger_than_a_chunk_come_one_by_one() {
    run(async {
        let s = open(&Disk::default());
        let big = "x".repeat(100_000);
        put(&s, &[("a", &big), ("b", &big), ("c", "")]).await;
        assert_eq!(dump(&s).await, rows(&[("a", &big), ("b", &big), ("c", "")]));
    });
}

#[test]
fn full_memory_fails_the_statement_and_serves_reads() {
    run(async {
        let mut settings = Settings::default();
        settings.txn.max_memory_bytes = 100_000;
        let s = open_with(&Disk::default(), settings);
        let full = StoreError::Txn(TxnError::OutOfMemory);
        put(&s, &[("a", &"x".repeat(60_000))]).await;
        assert!((60_000..70_000).contains(&s.memory_bytes().unwrap()));
        // What open transactions hold counts, not only what is committed.
        let (t, u) = (begin(&s, ReadCommitted), begin(&s, ReadCommitted));
        t.write(&key("b"), Some(&[b'x'; 20_000])).unwrap();
        let save = u.savepoint().unwrap();
        let big = [b'x'; 20_000];
        assert_eq!(u.insert_unique(&key("c"), &big).await, Err(full));
        assert_eq!(full.sqlstate(), "53200");
        assert_eq!(
            u.write(&key("d"), None),
            Err(StoreError::Txn(TxnError::InFailedTransaction))
        );
        u.rollback_to(save).unwrap();
        u.write(&key("d"), Some(b"small")).unwrap();
        assert_eq!(t.write(&key("e"), Some(&big)), Err(full));
        assert_eq!(t.commit().await, Ok(Ended::RolledBack), "none of t");
        assert_eq!(u.insert_unique(&key("c"), &big).await, Ok(Insert::Inserted));
        assert_eq!(u.commit().await, Ok(Ended::Committed), "t's bytes are free");
        let names: Vec<_> = dump(&s).await.into_iter().map(|r| r.0).collect();
        assert_eq!(names, ["a", "c", "d"]);
    });
}

#[test]
fn a_transaction_larger_than_the_logs_own_bound_commits() {
    run(async {
        let mut settings = Settings::default();
        settings.log.raft.max_uncommitted_bytes = 100_000;
        settings.txn.max_write_bytes = 1 << 20;
        let disk = Disk::default();
        let s = open_with(&disk, settings.clone());
        let big = "x".repeat(900_000);
        put(&s, &[("a", &big)]).await;
        let s = open_with(&disk, settings);
        assert_eq!(dump(&s).await, rows(&[("a", &big)]));
        let t = begin(&s, ReadCommitted);
        let more = [b'x'; 1 << 20];
        let err = t.write(&key("b"), Some(&more)).unwrap_err();
        assert_eq!(err.sqlstate(), "54000");
    });
}

#[test]
fn a_finished_chunk_gives_no_rows_until_restarted() {
    run(async {
        let s = open(&Disk::default());
        put(&s, &[("a", "1"), ("b", "2"), ("c", "3")]).await;
        let t = begin(&s, ReadCommitted);
        let view = t.view().unwrap();
        let mut c = Chunk::new();
        let (a, b, end) = (key("a"), key("b"), key("d"));
        t.scan(view, Included(&a), Excluded(&b), &mut c)
            .await
            .unwrap();
        assert_eq!((c.len(), c.more()), (1, false));
        t.scan(view, Included(&b), Excluded(&end), &mut c)
            .await
            .unwrap();
        assert_eq!((c.len(), c.more()), (0, false), "never another range's");
        c.restart();
        t.scan(view, Included(&b), Excluded(&end), &mut c)
            .await
            .unwrap();
        assert_eq!((c.len(), c.row(0).0), (2, &b[..]));
    });
}

#[test]
fn a_dead_disk_stops_the_store_and_never_acknowledges() {
    run(async {
        let disk = Disk::default();
        let s = open(&disk);
        put(&s, &[("a", "1")]).await;
        let other = begin(&s, ReadCommitted);
        let view = other.view().unwrap();
        {
            let mut d = disk.0.lock().unwrap();
            d.dies_after = Some(d.ops);
        }
        let t = begin(&s, ReadCommitted);
        t.write(&key("a"), Some(b"2")).unwrap();
        assert_eq!(t.commit().await, Err(StoreError::Unknown));
        assert_eq!(other.view(), Err(StoreError::Stopped));
        let a = key("a");
        let read = other.read(view, &a, |v| v.is_some()).await;
        assert_eq!(read, Err(StoreError::Stopped));
        let mut chunk = Chunk::new();
        let scan = other.scan(view, Included(&a), Unbounded, &mut chunk);
        assert_eq!(scan.await, Err(StoreError::Stopped));
        assert_eq!(other.commit().await, Err(StoreError::Stopped));
        let begun = begin_with(&s, ReadCommitted, Limits::default());
        assert_eq!(begun.err(), Some(StoreError::Stopped));
        assert_eq!(s.tick(), Err(StoreError::Stopped));
    });
}

#[test]
fn a_moved_row_is_followed() {
    run(async {
        let s = open(&Disk::default());
        put(&s, &[("a", "1")]).await;
        let t = begin(&s, ReadCommitted);
        let view = t.view().unwrap();
        let w = begin(&s, ReadCommitted);
        w.write(&key("a"), None).unwrap();
        assert_eq!(w.insert_unique(&key("b"), b"1").await, Ok(Insert::Inserted));
        w.note_move(&key("a"), &key("b")).unwrap();
        w.commit().await.unwrap();
        let got = t.lock_current(view, &key("a"), Update).await;
        assert_eq!(got, Ok(Current::Changed(key("b").into())));
    });
}

#[test]
fn a_row_changed_since_the_snapshot_fails_repeatable_read() {
    run(async {
        let s = open(&Disk::default());
        put(&s, &[("a", "1")]).await;
        let t = begin(&s, RepeatableRead);
        let view = t.view().unwrap();
        put(&s, &[("a", "2")]).await;
        let err = t.lock_current(view, &key("a"), Update).await.unwrap_err();
        assert_eq!(err, StoreError::Txn(TxnError::SerializationFailure));
        // Its view was good, but the transaction failed.
        let failed = StoreError::Txn(TxnError::InFailedTransaction);
        let a = key("a");
        let read = t.read(view, &a, |v| v.is_some()).await;
        assert_eq!(read, Err(failed));
        let mut chunk = Chunk::new();
        let scan = t.scan(view, Included(&a), Unbounded, &mut chunk);
        assert_eq!(scan.await, Err(failed));
        assert_eq!(t.commit().await, Ok(Ended::RolledBack));
    });
}

#[test]
fn every_error_has_postgres_code() {
    for (e, code) in [
        (StoreError::Txn(TxnError::SerializationFailure), "40001"),
        (StoreError::Txn(TxnError::NoSuchTxn), "40001"),
        (StoreError::Txn(TxnError::Deadlock), "40P01"),
        (StoreError::LockTimeout, "55P03"),
        (StoreError::NotServing, "57P03"),
        (StoreError::Unknown, "08007"),
        (StoreError::Stopped, "58030"),
    ] {
        assert_eq!(e.sqlstate(), code, "{e}");
    }
}

#[test]
fn a_transaction_knows_the_live_rows_it_wrote() {
    run(async {
        let s = open(&Disk::default());
        put(&s, &[("a", "1"), ("b", "2")]).await;
        let t = begin(&s, ReadCommitted);
        t.write(&key("b"), None).unwrap();
        t.write(&key("c"), Some(b"3")).unwrap();
        let wrote = ["a", "b", "c", "d"].map(|k| t.wrote(&key(k)).unwrap());
        assert_eq!(wrote, [false, false, true, false]);
    });
}

#[test]
fn limits_changed_later_hold_for_the_next_wait() {
    run(async {
        let s = open(&Disk::default());
        let a = begin(&s, ReadCommitted);
        a.lock_object(&key("x"), Update).await.unwrap();
        let b = begin(&s, ReadCommitted);
        assert_ne!(a.id(), b.id());
        b.set_limits(Limits {
            lock: Some(Duration::from_millis(1)),
            ..Limits::default()
        });
        let wait = b.lock_object(&key("x"), Update).await;
        assert_eq!(wait, Err(StoreError::LockTimeout));
    });
}

#[test]
fn a_released_savepoint_is_gone() {
    run(async {
        let s = open(&Disk::default());
        let t = begin(&s, ReadCommitted);
        let save = t.savepoint().unwrap();
        t.release(save).unwrap();
        assert!(t.rollback_to(save).is_err());
    });
}

/// Where a row went is remembered for the views that saw it at its old key.
#[test]
fn a_dropped_pin_lets_go_what_its_view_needed() {
    run(async {
        let s = open(&Disk::default());
        put(&s, &[("a", "1")]).await;
        let t = begin(&s, ReadCommitted);
        let pin = t.pin(t.view().unwrap()).unwrap();
        drop(t);
        let w = begin(&s, ReadCommitted);
        w.write(&key("a"), None).unwrap();
        w.insert_unique(&key("b"), b"1").await.unwrap();
        w.note_move(&key("a"), &key("b")).unwrap();
        w.commit().await.unwrap();
        drop(w);
        let pinned = s.memory_bytes().unwrap();
        drop(pin);
        assert!(s.memory_bytes().unwrap() < pinned);
    });
}
