//! AC-484 to AC-487: buckets whose files are worked on side by side, and commits that wait for merges that
//! are late.

#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod cluster;
mod common;

use std::future::Future;
use std::pin::pin;
use std::task::{Context, Waker};
use std::time::Duration;

use cell::{Cell, small};
use cluster::World;
use common::{begin, run};
use pscale_blob::{Faults, ObjectKey, Transport};
use pscale_store::{Limits, Store, StoreError};
use pscale_txn::{BeginOptions, Isolation, Layout};
use tokio::time::Instant;

/// A key of the database whose id is `db`.
fn of(db: u64, k: &str) -> Vec<u8> {
    [&db.to_be_bytes()[..], k.as_bytes()].concat()
}

async fn put(s: &Store, k: &[u8], v: &[u8]) -> Result<(), StoreError> {
    let t = begin(s, Isolation::ReadCommitted);
    t.write(k, Some(v))?;
    t.commit().await.map(|_| ())
}

async fn has(s: &Store, k: &[u8]) -> bool {
    let t = begin(s, Isolation::ReadCommitted);
    t.read_latest(k, |v| v.is_some()).await.unwrap()
}

/// Three buckets, from databases 0, 8 and 16 on.
fn three() -> Cell {
    let mut cell = Cell::default();
    cell.layout = Layout::new([(0, 1), (8, 2), (16, 3)]);
    cell
}

/// AC-484: while one worker is halfway through a bucket another does the next, and not the same one; a
/// worker that gives up leaves its bucket to others.
#[test]
fn a_long_job_holds_no_other_bucket_up() {
    run(async {
        let mut cell = three();
        let s = cell.open(small());
        put(&s, &of(1, "a"), &[1; 9_000]).await.unwrap();
        put(&s, &of(9, "a"), &[2; 5_000]).await.unwrap();
        cell.objects.set_faults(Faults {
            latency: Duration::from_millis(1),
            ..Faults::NONE
        });
        {
            let mut first = pin!(s.maintain());
            let polled = first.as_mut().poll(&mut Context::from_waker(Waker::noop()));
            assert!(polled.is_pending(), "it waits for the object store");
            // Whoever comes next is not kept by it.
            let second = tokio::time::timeout(Duration::from_secs(20), s.maintain());
            second.await.expect("the second bucket's turn").unwrap();
            let left = s.memory_bytes().unwrap();
            assert!((9_000..10_000).contains(&left), "{left} bytes");
        }
        s.maintain().await.unwrap();
        assert!(s.memory_bytes().unwrap() < 1_000, "all is folded");
        assert!(has(&s, &of(1, "a")).await && has(&s, &of(9, "a")).await);
    });
}

/// The only file there is.
async fn file(c: &Cell) -> ObjectKey {
    let all = c.objects.list("", None).await.unwrap().keys;
    let mut files = all.into_iter().filter(|k| k.as_str().contains("/sst/"));
    let one = files.next().unwrap();
    assert!(files.next().is_none());
    one
}

/// How long a commit to `k` waits, on a clock that moves only while all wait.
async fn commit(s: &Store, k: &[u8]) -> Result<Duration, StoreError> {
    tokio::time::pause();
    let start = Instant::now();
    let done = put(s, k, &[5; 2_000]).await;
    let took = start.elapsed();
    tokio::time::resume();
    done.map(|_| took)
}

/// AC-486: once merges of a bucket fail and it has as many files as it may, commits to it wait, longer with
/// each more, and are refused at half more. Reads and other buckets go on, and so do commits once a merge
/// went through.
#[test]
fn commits_wait_only_for_merges_that_are_late() {
    run(async {
        let mut cell = three();
        cell.fold.policy.l0_files_max = 4;
        cell.fold.policy.l0_merge_files = 4;
        let s = cell.open(small());
        put(&s, &of(1, "a"), &[1; 2_000]).await.unwrap();
        s.maintain().await.unwrap();
        // What no merge can read from now on.
        let damaged = file(&cell).await;
        let good = cell.objects.peek(&damaged).unwrap();
        cell.objects.poke(&damaged, b"junk"[..].into());
        let again = async || {
            cell.clock.jump(Duration::from_secs(61));
            s.maintain().await
        };
        let quick = Duration::from_millis(90);
        for n in 2..4 {
            assert!(commit(&s, &of(1, "b")).await.unwrap() < quick, "{n} files");
            again().await.unwrap();
            assert!(!s.merges_are_late());
        }
        for (files, wait) in [(4, 100), (5, 200), (6, 300)] {
            let before = commit(&s, &of(1, "b")).await;
            if files > 4 {
                let least = Duration::from_millis(wait - 100);
                let before = before.unwrap();
                assert!(before >= least && before < least + quick, "{before:?}");
            }
            again().await.unwrap_err();
            assert!(s.merges_are_late(), "{files} files");
            // One that is to be prompt waits for none, and is rolled back where any other is refused.
            let limits = Limits {
                prompt: true,
                ..Limits::default()
            };
            let o = BeginOptions::new(Isolation::ReadCommitted);
            for (n, late) in [(1, files == 6), (9, false)] {
                let t = s.begin(o, limits).unwrap();
                t.write(&of(n, "b"), Some(b"v")).unwrap();
                let start = Instant::now();
                assert_eq!(t.commit().await == Err(StoreError::Behind), late);
                assert!(start.elapsed() < quick);
                let after = begin(&s, Isolation::ReadCommitted);
                let is_there = after.read_latest(&of(n, "b"), |v| v == Some(b"v")).await;
                assert_eq!(is_there, Ok(!late));
            }
        }
        let refused = commit(&s, &of(1, "b")).await.unwrap_err();
        assert_eq!((refused, refused.sqlstate()), (StoreError::Behind, "53400"));
        // However often it failed, it is tried again each minute.
        for _ in 0..10 {
            again().await.unwrap_err();
        }
        // Who only reads, and who writes elsewhere, hears nothing of it.
        assert!(has(&s, &of(1, "b")).await);
        assert!(commit(&s, &of(9, "a")).await.unwrap() < quick);
        cell.objects.poke(&damaged, good);
        again().await.unwrap();
        assert!(!s.merges_are_late());
        assert!(commit(&s, &of(1, "b")).await.unwrap() < quick);
        assert!(has(&s, &of(1, "a")).await);
    });
}

/// AC-486: a leader that was late and comes back after another merged the files is not late any more.
#[test]
fn a_leader_that_comes_back_is_not_late() {
    run(async {
        let mut w = World::new(3, 3, 1);
        let mut cell = Cell::default();
        cell.fold.policy.l0_files_max = 4;
        cell.fold.policy.l0_merge_files = 4;
        (w.cell, w.settings) = (Some(cell), small());
        w.start_all();
        let first = w.elect(1);
        let s = w.store(first, 1);
        let k = of(1, "a");
        w.until(put(&s, &k, &[1; 2_000])).await.unwrap();
        w.until(s.maintain()).await.unwrap();
        let damaged = file(w.cell.as_ref().unwrap()).await;
        let objects = w.cell.as_ref().unwrap().objects.clone();
        let good = objects.peek(&damaged).unwrap();
        objects.poke(&damaged, b"junk"[..].into());
        for _ in 0..3 {
            w.until(put(&s, &k, &[1; 2_000])).await.unwrap();
            let _ = w.until(s.maintain()).await;
            w.run(Duration::from_secs(61));
        }
        assert!(s.merges_are_late());
        objects.poke(&damaged, good);
        w.net.lock().unwrap().alone.insert(first);
        w.run(Duration::from_secs(3));
        let second = w.elect(1);
        assert_ne!(second, first);
        let other = w.store(second, 1);
        w.until(other.maintain()).await.unwrap();
        assert!(!s.merges_are_late(), "it leads no more");
        w.net.lock().unwrap().alone.clear();
        for _ in 0..20 {
            let now = w.elect(1);
            if now == first {
                break;
            }
            w.net.lock().unwrap().alone.insert(now);
            w.run(Duration::from_secs(3));
            w.net.lock().unwrap().alone.clear();
        }
        assert_eq!(w.elect(1), first);
        // Not before it has looked at the files, nor while it can't.
        tokio::time::pause();
        w.until(put(&s, &k, &[1; 2_000])).await.unwrap();
        tokio::time::resume();
        objects.set_faults(Faults {
            server_error: 1.0,
            ..Faults::NONE
        });
        assert!(w.until(s.maintain()).await.is_err());
        assert!(!s.merges_are_late());
        objects.set_faults(Faults::NONE);
        w.run(Duration::from_secs(61));
        w.until(s.maintain()).await.unwrap();
        assert!(!s.merges_are_late());
    });
}
