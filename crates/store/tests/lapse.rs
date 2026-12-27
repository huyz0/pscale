//! A leader that nobody answers for longer than its read lease, but who leads all the time: its transactions wait
//! and go on.

#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod cluster;
mod common;
mod spanning;

use std::ops::Bound::{Excluded, Included};
use std::sync::Arc;
use std::time::Duration;

use cell::{Cell, small};
use cluster::World;
use common::{Pinned, begin, key, poll};
use pscale_blob::Faults;
use pscale_store::{Chunk, Ended, Limits, Store, StoreError, Txn};
use pscale_txn::Isolation::{ReadCommitted, RepeatableRead, Serializable};
use pscale_txn::{IfHeld, Isolation, LockMode, RowOp, RowOps, TxnError};

/// Three nodes, their leader, and the rows `a` and `b`.
async fn three() -> (World, u64, Store) {
    let mut w = World::new(1, 3, 1);
    w.start_all();
    let id = w.elect(1);
    let s = w.store(id, 1);
    let t = begin(&s, ReadCommitted);
    for k in ["a", "b"] {
        t.write(&key(k), Some(b"1")).unwrap();
    }
    assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed));
    (w, id, s)
}

/// Nobody answers node `id`, until it does not serve.
fn lapse(w: &mut World, id: u64, s: &Store) {
    w.net.lock().unwrap().alone.insert(id);
    while s.serves() {
        w.step();
    }
    assert!(s.leads());
}

/// The network is well, and the leader serves again. Who waits for that looks again after 100 ms at most, by a
/// clock that stands still while the world's goes on.
async fn back(w: &mut World, s: &Store) {
    w.net.lock().unwrap().alone.clear();
    w.net.lock().unwrap().deaf.clear();
    while !s.serves() {
        w.step();
    }
    tokio::time::sleep(Duration::from_millis(110)).await;
}

/// What `f` comes to, which does not end before the leader serves again.
async fn waits<T>(w: &mut World, s: &Store, mut f: Pinned<T>) -> T {
    assert!(poll(&mut f).is_none(), "it waits");
    back(w, s).await;
    let r = w.until(f).await;
    assert!(s.serves(), "it led all the time");
    r
}

fn deletes() -> RowOps {
    let mut ops = RowOps::default();
    ["a", "b"]
        .iter()
        .for_each(|k| ops.push(RowOp::Lock(&key(k), LockMode::Update)));
    ops
}

#[test]
fn a_statement_goes_on_once_the_leader_serves_again() {
    common::run(async {
        let (mut w, id, s) = three().await;
        let t = Arc::new(begin(&s, ReadCommitted));
        let view = t.view().unwrap();
        for which in 0..6 {
            lapse(&mut w, id, &s);
            let t = Arc::clone(&t);
            let f: Pinned<Result<bool, StoreError>> = Box::pin(async move {
                Ok(match which {
                    0 => t.read(view, &key("a"), |v| v == Some(b"1")).await?,
                    1 => t.look().await?.ts() >= view.ts(),
                    2 => t.lock_object(&key("c"), LockMode::Update).await.is_ok(),
                    5 => t.try_lock_object(&key("d"), LockMode::Update).await?,
                    3 => {
                        let (done, r) = t.run_rows(view, &deletes(), 0).await;
                        r?;
                        done == 2
                    }
                    _ => {
                        t.lock_rows(view, &deletes(), (IfHeld::Wait, 2))
                            .await?
                            .len()
                            == 2
                    }
                })
            });
            assert_eq!(waits(&mut w, &s, f).await, Ok(true), "{which}");
        }
        assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed));
    });
}

#[test]
fn a_commit_waits_and_is_not_lost() {
    common::run(async {
        let (mut w, id, s) = three().await;
        let t = begin(&s, RepeatableRead);
        t.write(&key("a"), Some(b"2")).unwrap();
        lapse(&mut w, id, &s);
        // What it does to itself alone needs nobody.
        t.statement().unwrap();
        let sp = t.savepoint().unwrap();
        t.rollback_to(sp).unwrap();
        t.release(sp).unwrap();
        let commit: Pinned<_> = Box::pin(async move { t.commit().await });
        assert_eq!(waits(&mut w, &s, commit).await, Ok(Ended::Committed));
        let t = begin(&s, ReadCommitted);
        let view = t.view().unwrap();
        let a = key("a");
        let new = t.read(view, &a, |v| v == Some(b"2"));
        assert_eq!(w.until(new).await, Ok(true));
    });
}

/// It does not wait for ever: another leads by then, and nothing of the transaction is left.
#[test]
fn one_whose_leader_is_gone_ends() {
    common::run(async {
        let (mut w, id, s) = three().await;
        let begun = || -> Txn {
            let t = begin(&s, ReadCommitted);
            t.write(&key("c"), None).unwrap();
            t
        };
        let (t, reader) = (begun(), begin(&s, ReadCommitted));
        lapse(&mut w, id, &s);
        let mut commit: Pinned<_> = Box::pin(async move { t.commit().await });
        let mut look: Pinned<_> = Box::pin(async move { reader.look().await.map(|_| ()) });
        assert!(poll(&mut commit).is_none() && poll(&mut look).is_none());
        w.run(Duration::from_secs(3));
        assert!(!s.leads());
        let gone = StoreError::Txn(TxnError::NoSuchTxn);
        assert_eq!(w.until(commit).await, Err(gone));
        assert_eq!(w.until(look).await, Err(StoreError::NotServing));
    });
}

/// The rows of a scan at `iso` of 60 in memory and files, whose lease lapses after so many `looks` at it, 1 ms apart;
/// and whether it was still under way then.
async fn scanned(iso: Isolation, looks: usize) -> (Result<usize, StoreError>, bool) {
    let mut w = World::new(3, 3, 1);
    (w.cell, w.settings) = (Some(Cell::default()), small());
    w.start_all();
    let id = w.elect(1);
    let s = w.store(id, 1);
    for i in 0..60 {
        let t = begin(&s, ReadCommitted);
        t.write(&key(&format!("{i:02}")), Some(&[7; 40])).unwrap();
        assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed));
        if i == 40 {
            w.until(s.maintain()).await.unwrap();
        }
    }
    let cell = w.cell.as_ref().unwrap();
    assert!(cell.served()[1] > 0, "it wrote files");
    cell.objects.set_faults(Faults {
        latency: Duration::from_millis(2),
        ..Faults::NONE
    });
    let t = begin(&s, iso);
    let mut scan: Pinned<Result<usize, StoreError>> = Box::pin(async move {
        let (view, mut chunk, mut rows) = (t.look().await?, Chunk::new(), 0);
        let (from, to) = (key("00"), key("99"));
        loop {
            let (from, to) = (Included(&from[..]), Excluded(&to[..]));
            t.scan(view, from, to, &mut chunk).await?;
            rows += chunk.len();
            if !chunk.more() {
                t.commit().await?;
                return Ok(rows);
            }
        }
    });
    for _ in 0..looks {
        if let Some(r) = poll(&mut scan) {
            return (r, false);
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    lapse(&mut w, id, &s);
    // What it read has come, and it goes on without the lease.
    let waits = poll(&mut scan).is_none();
    back(&mut w, &s).await;
    assert!(waits, "it waits");
    (w.until(scan).await, true)
}

/// Whenever the lease lapses: when the scan begins, while files are read, and when it notes what it read.
#[test]
fn a_scan_of_files_goes_on() {
    common::run(async {
        for iso in [ReadCommitted, Serializable] {
            let mut late = 0;
            for looks in 0..20 {
                let (r, under_way) = scanned(iso, looks).await;
                assert_eq!(r, Ok(60), "{iso:?}, {looks} looks");
                late += usize::from(under_way);
            }
            assert!(late > 1, "{iso:?}: it lapsed while files were read");
        }
    });
}

/// Any of the three groups that a transaction wrote in, at a statement and at `COMMIT`.
#[test]
fn a_transaction_over_groups_goes_on() {
    common::run(async {
        let (mut w, leaders) = spanning::apart(3);
        for late in 0..3 {
            for at_commit in [false, true] {
                let (id, group) = (leaders[late], late as u64 + 1);
                let s = w.store(id, group);
                let t = spanning::begin(&w, leaders[0], ReadCommitted);
                let write = async |g: u64, v: &[u8]| {
                    t.look().await.unwrap();
                    let at = t.at(g).await.unwrap();
                    at.write(&spanning::key(g, "a"), Some(v)).await
                };
                for g in 1..=3 {
                    w.until(write(g, b"1")).await.unwrap();
                }
                w.net.lock().unwrap().deaf.insert(id);
                let work = async {
                    if !at_commit {
                        t.statement().unwrap();
                        write(group, b"2").await?;
                    }
                    t.commit().await
                };
                let mut work = Box::pin(work);
                while s.serves() {
                    w.step();
                }
                assert!(s.leads());
                assert!(common::poll_pinned(work.as_mut()).is_none());
                back(&mut w, &s).await;
                assert_eq!(
                    w.until(work).await,
                    Ok(Ended::Committed),
                    "{late} {at_commit}"
                );
            }
        }
    });
}

/// `lock_timeout` counts from the first wait on, whatever happens to the lease meanwhile.
#[test]
fn a_lapse_does_not_make_a_lock_timeout_longer() {
    common::run(async {
        let (mut w, id, s) = three().await;
        let holder = begin(&s, ReadCommitted);
        let a = key("a");
        w.until(holder.lock_object(&a, LockMode::Update))
            .await
            .unwrap();
        let limits = Limits {
            lock: Some(Duration::from_secs(2)),
            ..Limits::default()
        };
        let t = common::begin_with(&s, ReadCommitted, limits).unwrap();
        let mut lock = Box::pin(t.lock_object(&a, LockMode::Update));
        assert!(common::poll_pinned(lock.as_mut()).is_none());
        tokio::time::sleep(Duration::from_millis(1_500)).await;
        lapse(&mut w, id, &s);
        assert!(common::poll_pinned(lock.as_mut()).is_none());
        back(&mut w, &s).await;
        // Paced by the clock that the timeout goes by, or a quick machine is through its steps before.
        let paced = async {
            loop {
                tokio::select! {
                    biased;
                    r = &mut lock => return r,
                    () = tokio::time::sleep(Duration::from_millis(1)) => w.step(),
                }
            }
        };
        let left = tokio::time::timeout(Duration::from_millis(1_200), paced);
        assert_eq!(left.await, Ok(Err(StoreError::LockTimeout)));
    });
}
