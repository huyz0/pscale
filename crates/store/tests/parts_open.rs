//! A part in another node's group begins with the first thing that is said to it, in one message.

#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod cluster;
mod common;
mod spanning;

use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use cluster::World;
use common::run;
use pscale_store::Ended;
use pscale_txn::Isolation::ReadCommitted;
use pscale_txn::LockMode;
use spanning::{apart, begin, key};

/// How many messages went over pipes, and how many of those were opened.
fn sent(w: &World) -> (u64, u64) {
    let n = w.net.lock().unwrap();
    (n.pipes.sent.load(Relaxed), n.pipes.opened)
}

#[test]
fn a_part_begins_with_its_first_operation() {
    run(async {
        let (mut w, leaders) = apart(3);
        let k = key(2, "k");
        for len in [10, 5 << 10] {
            let v = vec![b'v'; len];
            let before = sent(&w).0;
            let t = begin(&w, leaders[0], ReadCommitted);
            let write = async {
                t.view().unwrap();
                t.at(2).await.unwrap().write(&k, Some(&v)).await
            };
            w.until(write).await.unwrap();
            // There and back.
            assert_eq!(sent(&w).0 - before, 2);
            assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed));
            let t = begin(&w, leaders[0], ReadCommitted);
            let read = async {
                let view = t.view().unwrap();
                let at = t.at(2).await.unwrap();
                at.read(view, &k, |r| r == Some(&v[..])).await
            };
            assert_eq!(w.until(read).await, Ok(true));
        }
    });
}

/// A part that nothing was said to is none, and the transaction goes on without it.
#[test]
fn a_part_that_nothing_is_said_to_is_not_begun() {
    run(async {
        let (mut w, leaders) = apart(3);
        for commit in [true, false] {
            let before = sent(&w);
            let t = begin(&w, leaders[0], ReadCommitted);
            let home = async {
                t.view().unwrap();
                t.at(2).await.unwrap();
                let at = t.at(1).await.unwrap();
                at.write(&key(1, "h"), Some(b"1")).await
            };
            w.until(home).await.unwrap();
            match commit {
                true => assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed)),
                false => t.rollback(),
            }
            w.run(Duration::from_millis(100));
            assert_eq!(sent(&w), (before.0, before.1 + 1));
        }
    });
}

/// If the first operation has to wait, the answer to the opening does not wait for it.
#[test]
fn a_part_says_its_name_before_it_waits() {
    run(async {
        let (mut w, leaders) = apart(3);
        let lock = key(2, "lock");
        let take = async |t: &pscale_store::Txn| {
            let at = t.at(2).await?;
            at.lock_object(&lock, LockMode::Update).await
        };
        let holder = begin(&w, leaders[0], ReadCommitted);
        w.until(take(&holder)).await.unwrap();
        let before = sent(&w).0;
        let t = begin(&w, leaders[0], ReadCommitted);
        let mut waits = Box::pin(take(&t));
        for _ in 0..100 {
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            assert!(waits.as_mut().poll(&mut cx).is_pending());
            w.step();
        }
        assert_eq!(sent(&w).0 - before, 2);
        holder.rollback();
        w.until(waits).await.unwrap();
        assert_eq!(sent(&w).0 - before, 3);
    });
}
