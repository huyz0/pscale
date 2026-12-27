//! Many sessions on many threads: commits share flushes, and waits across threads end.

#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod common;

use std::ops::Bound::{Excluded, Included};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::time::Duration;

use cell::{Cell, small};
use common::{Disk, Steps, begin, begin_with, key, open, open_at};
use pscale_blob::Op;
use pscale_sim::Entropy;
use pscale_store::{Chunk, Ended, Limits, Settings, Store, blocking};
use pscale_txn::Isolation::{ReadCommitted, RepeatableRead};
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
                            .await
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
        let n = t
            .read_latest(&key("n"), |v| v.map(<[u8]>::to_vec))
            .await
            .unwrap();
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
            session: None,
            prompt: false,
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

/// A store whose flushes take a microsecond longer by its own clock than its syncs are told to.
struct Timed {
    disk: Disk,
    clock: Steps,
    s: Store,
    sync: Duration,
}

impl Timed {
    fn new(micros: u64) -> Self {
        let (disk, clock) = (Disk::default(), Steps::default());
        let s = open_at(&disk, Default::default(), clock.clone());
        let sync = Duration::from_micros(micros);
        Timed {
            disk,
            clock,
            s,
            sync,
        }
    }

    /// Whether another task runs while a commit of session `who` syncs.
    fn others_run(&self, who: Option<u64>) -> bool {
        others_run_beside_a_commit_of(self, who, 1)
    }
}

/// On one worker thread.
fn others_run_beside_a_commit_of(t: &Timed, who: Option<u64>, bytes: usize) -> bool {
    let Timed { disk, s, .. } = t;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .build()
        .unwrap();
    let ran = Arc::<AtomicBool>::default();
    let (seen, flag) = (Arc::<AtomicBool>::default(), Arc::clone(&ran));
    let answer = Arc::clone(&seen);
    let (clock, sync) = (t.clock.clone(), t.sync);
    disk.0.lock().unwrap().during_sync = Some(Box::new(move || {
        clock.jump(sync);
        for _ in 0..200 {
            if flag.load(SeqCst) {
                answer.store(true, SeqCst);
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }));
    let limits = Limits {
        session: who,
        prompt: false,
        ..Limits::default()
    };
    let t = begin_with(s, ReadCommitted, limits).unwrap();
    let value = vec![1; bytes];
    let commit = rt.spawn(async move {
        tokio::spawn(async move { ran.store(true, SeqCst) });
        t.write(&key("a"), Some(&value)).unwrap();
        t.commit().await
    });
    assert_eq!(rt.block_on(commit).unwrap(), Ok(Ended::Committed));
    disk.0.lock().unwrap().during_sync = None;
    seen.load(SeqCst)
}

/// Where syncs are slow, the only session at work syncs where it is; one of several hands the
/// others' tasks over first.
#[test]
fn only_a_lone_session_keeps_its_thread_while_it_syncs() {
    let t = Timed::new(200);
    assert!(t.others_run(Some(1)), "it only just came");
    t.clock.jump(Duration::from_secs(2));
    assert!(!t.others_run(Some(1)));
    let large = others_run_beside_a_commit_of(&t, Some(1), 100 << 10);
    assert!(large, "a long write");
    assert!(t.others_run(Some(2)), "another came");
    assert!(t.others_run(Some(1)), "and it is back");
    t.clock.jump(Duration::from_secs(2));
    assert!(!t.others_run(Some(1)));
    assert!(t.others_run(None), "nobody knows who");
    t.clock.jump(Duration::from_secs(2));
    assert!(t.others_run(None));
}

/// A session that others work beside hands them over too, unless the last flush was quick.
#[test]
fn a_flush_after_a_quick_one_keeps_its_thread() {
    let mut t = Timed::new(199);
    assert!(t.others_run(Some(1)), "nothing is known");
    t.sync = Duration::from_micros(200);
    assert!(!t.others_run(Some(2)));
    t.sync = Duration::from_micros(199);
    assert!(t.others_run(Some(1)), "the last was slow");
    assert!(!t.others_run(Some(2)));
    let large = others_run_beside_a_commit_of(&t, Some(1), 100 << 10);
    assert!(large, "a long write");
}

/// Whether `scan` ends while another session is in the middle of a read of its own.
async fn scans_beside_a_read(s: &Store, rows: usize) {
    let (inside, entered) = tokio::sync::oneshot::channel();
    let (done, wait) = std::sync::mpsc::channel();
    // To begin and to take a view needs the store alone, so it is done before.
    let (t, r) = (begin(s, ReadCommitted), begin(s, ReadCommitted));
    let view = t.view().unwrap();
    let reader = tokio::spawn(async move {
        let mut inside = Some(inside);
        let read = move |_: Option<&[u8]>| {
            if let Some(inside) = inside.take() {
                inside.send(()).unwrap();
            }
            wait.recv_timeout(Duration::from_secs(20)).is_ok()
        };
        r.read(r.view().unwrap(), &key("own"), read).await.unwrap()
    });
    entered.await.unwrap();
    let mut chunk = Chunk::new();
    let (from, to) = (key(""), key("~"));
    t.scan(view, Included(&from), Excluded(&to), &mut chunk)
        .await
        .unwrap();
    assert_eq!((chunk.len(), chunk.more()), (rows, false));
    let one = t.read(view, &key("a"), |v| v.map(<[u8]>::to_vec)).await;
    assert_eq!(one.unwrap().as_deref(), Some(&b"1"[..]));
    done.send(()).unwrap();
    assert!(reader.await.unwrap(), "the scan waited for the read");
}

#[test]
fn reads_and_scans_go_side_by_side() {
    let fill = async |s: &Store| {
        let t = begin(s, ReadCommitted);
        for (k, v) in [("a", b"1"), ("b", b"2"), ("own", b"3")] {
            t.write(&key(k), Some(v)).unwrap();
        }
        t.commit().await.unwrap();
    };
    threads(async {
        let s = open(&Disk::default());
        fill(&s).await;
        scans_beside_a_read(&s, 3).await;
        // The same with rows in files, once what is there is known.
        let mut cell = Cell::default();
        let s = cell.open(Settings {
            txn: pscale_txn::Settings {
                fold_bytes: 1,
                ..pscale_txn::Settings::default()
            },
            ..Settings::default()
        });
        fill(&s).await;
        while cell.served()[1] == 0 {
            s.maintain().await.unwrap();
        }
        let t = begin(&s, ReadCommitted);
        t.write(&key("own"), Some(b"4")).unwrap();
        t.commit().await.unwrap();
        scans_beside_a_read(&s, 3).await;
    });
}

/// Accounts are moved between by four sessions while a fifth thread folds and compacts and two
/// others add them up.
#[test]
fn sessions_on_other_threads_see_whole_transfers_beside_the_folds() {
    const ACCOUNTS: u64 = 40;
    // More than all the transfers can take from one.
    const EACH: u64 = 1_000_000;
    let mut cell = Cell::default();
    let s = cell.open(small());
    let account = |n: u64| key(&format!("{n:02}"));
    let amount = |v: &[u8]| u64::from_be_bytes(v[..8].try_into().unwrap());
    let row = |n: u64| [&n.to_be_bytes()[..], &[0; 40]].concat();
    threads(async {
        for n in 0..ACCOUNTS {
            let t = begin(&s, ReadCommitted);
            t.write(&account(n), Some(&row(EACH))).unwrap();
            t.commit().await.unwrap();
        }
        let folding = tokio::spawn({
            let s = s.clone();
            async move {
                loop {
                    s.maintain().await.unwrap();
                    tokio::task::yield_now().await;
                }
            }
        });
        let movers = (0..4).map(|seed| {
            let (s, objects) = (s.clone(), cell.objects.clone());
            tokio::spawn(async move {
                let mut rng = Entropy::new(seed);
                // The system may let the folding thread wait for all of the first rounds.
                for n in 0..30_000 {
                    if n >= 300 && objects.served(Op::Put) > 20 {
                        break;
                    }
                    let mut pair = [rng.below(ACCOUNTS), rng.below(ACCOUNTS)];
                    pair.sort_unstable();
                    if pair[0] == pair[1] {
                        continue;
                    }
                    let t = begin(&s, ReadCommitted);
                    for (i, n) in pair.into_iter().enumerate() {
                        let k = account(n);
                        t.lock_object(&k, Update).await.unwrap();
                        let had = t.read_latest(&k, |v| amount(v.unwrap())).await.unwrap();
                        let now = if i == 0 { had + 1 } else { had - 1 };
                        t.write(&k, Some(&row(now))).unwrap();
                    }
                    t.commit().await.unwrap();
                }
            })
        });
        let adders = (0..2).map(|_| {
            let s = s.clone();
            tokio::spawn(async move {
                let (from, to) = (key(""), key("~"));
                for _ in 0..200 {
                    let t = begin(&s, RepeatableRead);
                    let (view, mut chunk) = (t.view().unwrap(), Chunk::new());
                    let (mut rows, mut sum) = (0, 0);
                    loop {
                        let all = (Included(&from[..]), Excluded(&to[..]));
                        t.scan(view, all.0, all.1, &mut chunk).await.unwrap();
                        rows += chunk.len();
                        sum += (0..chunk.len())
                            .map(|i| amount(chunk.row(i).1))
                            .sum::<u64>();
                        if !chunk.more() {
                            break;
                        }
                    }
                    assert_eq!(rows, ACCOUNTS as usize);
                    assert_eq!(sum, EACH * ACCOUNTS);
                }
            })
        });
        for t in movers.chain(adders).collect::<Vec<_>>() {
            t.await.unwrap();
        }
        assert!(!folding.is_finished());
        folding.abort();
    });
    assert!(cell.served()[1] > 20, "too few folds");
}

/// A query's threads read through one transaction: a commit that several wait for wakes each.
#[test]
fn every_thread_of_a_reader_hears_of_the_commit() {
    let disk = Disk::default();
    let s = open(&disk);
    threads(async {
        for round in 0..5 {
            let r = Arc::new(begin(&s, ReadCommitted));
            let w = begin(&s, ReadCommitted);
            for k in 0..8 {
                w.write(&key(&format!("{k}")), Some(&[round])).unwrap();
            }
            disk.0.lock().unwrap().sync_takes = Duration::from_millis(100);
            let writes = tokio::spawn(async move { w.commit().await });
            tokio::time::sleep(Duration::from_millis(30)).await;
            let view = r.view().unwrap();
            let readers: Vec<_> = (0..8)
                .map(|k| {
                    let r = Arc::clone(&r);
                    tokio::spawn(async move {
                        let k = key(&format!("{k}"));
                        r.read(view, &k, |v| v.map(<[u8]>::to_vec)).await
                    })
                })
                .collect();
            for t in readers {
                let read = tokio::time::timeout(Duration::from_secs(20), t);
                assert_eq!(
                    read.await.expect("it is woken").unwrap(),
                    Ok(Some(vec![round]))
                );
            }
            assert_eq!(writes.await.unwrap(), Ok(Ended::Committed));
        }
    });
}
