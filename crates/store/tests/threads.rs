//! Many sessions on many threads: commits share flushes, and waits across threads end.

mod common;

use std::time::Duration;

use common::{Disk, begin, begin_with, key, open};
use pscale_store::{Ended, Limits, blocking};
use pscale_txn::Isolation::ReadCommitted;
use pscale_txn::LockMode::Update;

fn threads<F: Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_time()
        .build()
        .unwrap()
        .block_on(f)
}

#[test]
fn concurrent_commits_share_flushes() {
    let disk = Disk::default();
    let s = open(&disk);
    disk.0.lock().unwrap().sync_takes = Duration::from_millis(2);
    let before = disk.syncs();
    threads(async {
        let sessions: Vec<_> = (0..8)
            .map(|n| {
                let s = s.clone();
                tokio::spawn(async move {
                    for i in 0..50 {
                        let t = begin(&s, ReadCommitted);
                        t.write(&key(&format!("{n}-{i}")), Some(b"v")).unwrap();
                        assert_eq!(t.commit().await, Ok(Ended::Committed));
                    }
                })
            })
            .collect();
        for t in sessions {
            t.await.unwrap();
        }
        assert_eq!(common::dump(&s).await.len(), 400);
    });
    let syncs = disk.syncs() - before;
    assert!(syncs <= 200, "{syncs} syncs for 400 commits by 8 sessions");
}

#[test]
fn one_counter_loses_no_update() {
    let s = open(&Disk::default());
    threads(async {
        let sessions: Vec<_> = (0..6)
            .map(|_| {
                let s = s.clone();
                tokio::spawn(async move {
                    for _ in 0..50 {
                        let t = begin(&s, ReadCommitted);
                        t.lock_object(&key("n"), Update).await.unwrap();
                        let n = t
                            .read_latest(&key("n"), |v| {
                                v.map_or(0, |v| u64::from_be_bytes(v.try_into().unwrap()))
                            })
                            .unwrap();
                        blocking(std::thread::yield_now);
                        t.write(&key("n"), Some(&(n + 1).to_be_bytes())).unwrap();
                        t.commit().await.unwrap();
                    }
                })
            })
            .collect();
        for t in sessions {
            t.await.unwrap();
        }
        let t = begin(&s, ReadCommitted);
        let n = t.read_latest(&key("n"), |v| v.map(<[u8]>::to_vec)).unwrap();
        assert_eq!(n.unwrap(), 300u64.to_be_bytes());
    });
}

#[test]
fn a_commit_whose_session_left_is_flushed_by_the_tick() {
    let disk = Disk::default();
    let s = open(&disk);
    threads(async {
        disk.0.lock().unwrap().sync_takes = Duration::from_millis(100);
        let first = begin(&s, ReadCommitted);
        first.write(&key("a"), Some(b"1")).unwrap();
        let first = tokio::spawn(async move { first.commit().await });
        while disk.0.try_lock().is_ok() {
            tokio::task::yield_now().await;
        }
        // The first commit's flush is on its way: this one can only wait, and then goes.
        let second = begin(&s, ReadCommitted);
        second.write(&key("b"), Some(b"2")).unwrap();
        let gone = tokio::time::timeout(Duration::from_millis(1), second.commit()).await;
        assert!(gone.is_err());
        assert_eq!(first.await.unwrap(), Ok(Ended::Committed));
        let before = disk.syncs();
        s.tick().unwrap();
        assert_eq!(disk.syncs(), before + 1);
        assert_eq!(common::dump(&s).await.len(), 2);
    });
    let rows = common::run(async { common::dump(&open(&disk)).await });
    assert_eq!(rows.len(), 2);
}

#[test]
fn a_read_beside_a_flush_has_no_lock_timeout() {
    let disk = Disk::default();
    let s = open(&disk);
    threads(async {
        disk.0.lock().unwrap().sync_takes = Duration::from_millis(50);
        let limits = Limits {
            deadlock: Duration::from_millis(1),
            lock: Some(Duration::from_millis(1)),
        };
        let writer = begin(&s, ReadCommitted);
        writer.write(&key("a"), Some(b"1")).unwrap();
        let writer = tokio::spawn(async move { writer.commit().await });
        while disk.0.try_lock().is_ok() {
            tokio::task::yield_now().await;
        }
        let r = begin_with(&s, ReadCommitted, limits).unwrap();
        let seen = r.read(r.view().unwrap(), &key("a"), |v| v.is_some()).await;
        assert_eq!(seen, Ok(true), "it waited for the commit below its view");
        writer.await.unwrap().unwrap();
    });
}
