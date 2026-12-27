//! What must not hang or be misreported: failing disks, panics, cancelled sessions, reads and
//! waits beside a slow flush.

mod common;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{Commit, Disk, begin, begin_with, key, open, open_with, poll, run};
use pscale_store::{Ended, Limits, Settings, Store, StoreError};
use pscale_txn::Isolation::ReadCommitted;
use pscale_txn::LockMode::{NoKeyUpdate, Share, Update};
use pscale_txn::TxnError;

fn commit(s: &Store, k: &str, bytes: usize) -> Commit {
    let t = begin(s, ReadCommitted);
    t.write(&key(k), Some(&vec![b'v'; bytes])).unwrap();
    Box::pin(async move { t.commit().await })
}

/// Awaits `f`, which must end.
async fn soon<F: Future>(f: F) -> F::Output {
    tokio::time::timeout(Duration::from_secs(10), f)
        .await
        .expect("it hangs")
}

/// Runs `f` during every sync from now on.
fn during_sync(disk: &Disk, f: impl FnMut() + Send + 'static) {
    disk.0.lock().unwrap().during_sync = Some(Box::new(f));
}

#[test]
fn a_log_file_that_cannot_be_created_stops_the_store() {
    // The next file is begun by a commit's own flush, or by one that follows another's sync.
    for joined in [false, true] {
        run(async {
            let mut settings = Settings::default();
            settings.log.store.file_bytes = 64 << 10;
            let disk = Disk::default();
            let s = open_with(&disk, settings);
            disk.0.lock().unwrap().full = true;
            let late: Arc<Mutex<Option<Commit>>> = Arc::default();
            let first = if joined {
                let (s2, late) = (s.clone(), late.clone());
                during_sync(&disk, move || {
                    let mut l = late.lock().unwrap();
                    if l.is_none() {
                        let mut c = commit(&s2, "b", 100_000);
                        assert_eq!(poll(&mut c), None);
                        *l = Some(c);
                    }
                });
                commit(&s, "a", 1)
            } else {
                commit(&s, "a", 100_000)
            };
            let first = soon(first).await;
            if joined {
                assert_eq!(first, Ok(Ended::Committed));
                let late = late.lock().unwrap().take().unwrap();
                assert_eq!(soon(late).await, Err(StoreError::Unknown));
            } else {
                assert_eq!(first, Err(StoreError::Unknown));
            }
            assert_eq!(s.tick(), Err(StoreError::Stopped));
        });
    }
}

/// A read beside others has changed nothing when it panics, so the store goes on.
#[test]
fn a_panic_in_a_shared_read_harms_nobody() {
    run(async {
        let s = open(&Disk::default());
        assert_eq!(commit(&s, "a", 1).await, Ok(Ended::Committed));
        let t = begin(&s, ReadCommitted);
        let view = t.view().unwrap();
        let broken = catch_unwind(AssertUnwindSafe(|| {
            let read = t.read(view, b"12345678", |_| panic!("a decoder's bug"));
            let _: Option<Result<(), _>> = futures_poll(std::pin::pin!(read));
        }));
        assert!(broken.is_err());
        assert_eq!(commit(&s, "b", 1).await, Ok(Ended::Committed));
        assert_eq!(s.tick(), Ok(()));
    });
}

#[test]
fn a_panic_under_the_lock_ends_every_wait() {
    run(async {
        let disk = Disk::default();
        let s = open(&disk);
        let holder = begin(&s, ReadCommitted);
        holder.lock_object(&key("x"), Update).await.unwrap();
        let waiter = begin(&s, ReadCommitted);
        let x = key("x");
        let mut wait = Box::pin(waiter.lock_object(&x, Update));
        assert!(futures_poll(wait.as_mut()).is_none());
        let late: Arc<Mutex<Option<Commit>>> = Arc::default();
        let (s2, late2) = (s.clone(), late.clone());
        during_sync(&disk, move || {
            let mut c = commit(&s2, "late", 1);
            assert_eq!(poll(&mut c), None);
            *late2.lock().unwrap() = Some(c);
            let t = begin(&s2, ReadCommitted);
            let broken = catch_unwind(AssertUnwindSafe(|| {
                let read = t.read_latest(b"", |_| panic!("a decoder's bug"));
                let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
                let _: std::task::Poll<Result<(), _>> = std::pin::pin!(read).poll(&mut cx);
            }));
            assert!(broken.is_err());
        });
        // Its record is durable, but nobody can say so any more.
        assert_eq!(soon(commit(&s, "a", 1)).await, Err(StoreError::Unknown));
        let late = late.lock().unwrap().take().unwrap();
        assert_eq!(soon(late).await, Err(StoreError::Unknown));
        assert_eq!(soon(wait).await, Err(StoreError::Stopped));
        assert_eq!(s.tick(), Err(StoreError::Stopped));
    });
}

fn futures_poll<F: Future>(f: std::pin::Pin<&mut F>) -> Option<F::Output> {
    match f.poll(&mut std::task::Context::from_waker(std::task::Waker::noop())) {
        std::task::Poll::Ready(r) => Some(r),
        std::task::Poll::Pending => None,
    }
}

#[test]
fn a_panic_while_flushing_ends_every_commit() {
    run(async {
        let disk = Disk::default();
        let s = open(&disk);
        let late: Arc<Mutex<Option<Commit>>> = Arc::default();
        let (s2, late2) = (s.clone(), late.clone());
        during_sync(&disk, move || {
            let mut c = commit(&s2, "late", 1);
            assert_eq!(poll(&mut c), None);
            *late2.lock().unwrap() = Some(c);
            panic!("the disk's code broke");
        });
        let mut first = commit(&s, "a", 1);
        assert!(catch_unwind(AssertUnwindSafe(|| poll(&mut first))).is_err());
        let late = late.lock().unwrap().take().unwrap();
        assert_eq!(soon(late).await, Err(StoreError::Unknown));
        assert!(begin_with(&s, ReadCommitted, Limits::default()).is_err());
    });
}

#[test]
fn a_short_key_is_the_callers_bug_and_stops_nobody() {
    run(async {
        let s = open(&Disk::default());
        let t = begin(&s, ReadCommitted);
        let write = catch_unwind(AssertUnwindSafe(|| t.write(b"short", None)));
        assert!(write.is_err());
        assert_eq!(t.commit().await, Ok(Ended::Committed));
    });
}

#[test]
fn a_session_flushes_only_until_its_own_commit_is_durable() {
    run(async {
        let mut settings = Settings::default();
        settings.log.window_bytes = 1_000;
        let disk = Disk::default();
        let s = open_with(&disk, settings);
        let late: Arc<Mutex<Vec<Commit>>> = Arc::default();
        let (s2, late2) = (s.clone(), late.clone());
        // A bulk load: a whole window arrives during every sync.
        during_sync(&disk, move || {
            let mut l = late2.lock().unwrap();
            if l.len() < 20 {
                let mut c = commit(&s2, &format!("bulk{}", l.len()), 2_000);
                assert_eq!(poll(&mut c), None);
                l.push(c);
            }
        });
        let before = disk.syncs();
        assert_eq!(commit(&s, "a", 1).await, Ok(Ended::Committed));
        assert_eq!(disk.syncs() - before, 1);
        // The next one's session is woken to go on, without a tick.
        let next = late.lock().unwrap().remove(0);
        assert_eq!(soon(next).await, Ok(Ended::Committed));
    });
}

#[test]
fn a_session_that_leaves_passes_the_next_flush_on() {
    run(async {
        let disk = Disk::default();
        let s = open(&disk);
        let late: Arc<Mutex<Vec<Commit>>> = Arc::default();
        let (s2, late2) = (s.clone(), late.clone());
        during_sync(&disk, move || {
            let mut l = late2.lock().unwrap();
            if l.is_empty() {
                for k in ["b", "c"] {
                    l.push(commit(&s2, k, 1));
                    assert_eq!(poll(l.last_mut().unwrap()), None);
                }
            }
        });
        let first = commit(&s, "a", 1);
        // `c` sleeps on this runtime before `b`, whose turn it is, goes away.
        assert_eq!(first.await, Ok(Ended::Committed));
        let (b, mut c) = {
            let mut l = late.lock().unwrap();
            let c = l.pop().unwrap();
            (l.pop().unwrap(), c)
        };
        let (done, ()) = tokio::join!(soon(&mut c), async { drop(b) });
        assert_eq!(done, Ok(Ended::Committed));
    });
}

#[test]
fn a_waiter_woken_often_still_finds_its_deadlock() {
    run(async {
        let s = open(&Disk::default());
        let limits = Limits {
            deadlock: Duration::from_millis(40),
            lock: None,
            session: None,
            prompt: false,
        };
        let a = begin_with(&s, ReadCommitted, limits).unwrap();
        let b = begin_with(&s, ReadCommitted, limits).unwrap();
        let (x, y) = (key("x"), key("y"));
        let view = |t: &pscale_store::Txn| t.view().unwrap();
        a.lock_current(view(&a), &y, Update).await.unwrap();
        b.lock_current(view(&b), &x, Share).await.unwrap();
        // Others take and leave a share of x all the time, each time waking a.
        let churn = async {
            loop {
                let t = begin(&s, ReadCommitted);
                t.lock_current(view(&t), &x, Share).await.unwrap();
                tokio::time::sleep(Duration::from_millis(5)).await;
                drop(t);
            }
        };
        let cycle = async {
            // b waits first and has looked before a closes the cycle.
            let (ra, rb) = tokio::join!(
                async {
                    tokio::time::sleep(Duration::from_millis(60)).await;
                    let r = a.lock_current(view(&a), &x, NoKeyUpdate).await;
                    r.map(|_| ())
                },
                b.lock_current(view(&b), &y, Update),
            );
            assert_eq!(ra, Err(StoreError::Txn(TxnError::Deadlock)));
            assert!(rb.is_ok());
        };
        tokio::select! {
            () = churn => {}
            () = soon(cycle) => {}
        }
    });
}

#[test]
fn a_wait_given_up_leaves_the_queue_at_once() {
    run(async {
        let s = open(&Disk::default());
        let [a, b, c] = [(); 3].map(|()| begin(&s, ReadCommitted));
        a.lock_object(&key("x"), Share).await.unwrap();
        let give_up = Duration::from_millis(1);
        let x = key("x");
        let cancelled = tokio::time::timeout(give_up, b.lock_object(&x, Update)).await;
        assert!(cancelled.is_err());
        soon(c.lock_object(&key("x"), Share)).await.unwrap();
    });
}
