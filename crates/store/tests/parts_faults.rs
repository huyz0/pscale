//! Parts of transactions in groups of other nodes, when something is wrong with the group, and what
//! is left of a transaction once it ended.

#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod cluster;
mod common;
mod spanning;

use std::future::{Future, poll_fn};
use std::ops::Bound::{Excluded, Included};
use std::pin::pin;
use std::time::Duration;

use cell::{Cell, small};
use cluster::World;
use common::run;
use pscale_blob::Faults;
use pscale_store::{Chunk, Ended, StoreError, Txn};
use pscale_txlog::GroupId;
use pscale_txn::Isolation::ReadCommitted;
use pscale_txn::{LockMode, TxnError};
use spanning::{ERROR, apart, begin, key, world};

const GONE: StoreError = StoreError::Txn(TxnError::NoSuchTxn);

async fn write(t: &Txn, group: GroupId, k: &str, v: &[u8]) -> Result<(), StoreError> {
    let at = t.at(group).await?;
    t.view()?;
    at.write(&key(group, k), Some(v)).await
}

async fn read(t: &Txn, group: GroupId, k: &str) -> Result<Option<Vec<u8>>, StoreError> {
    let at = t.at(group).await?;
    let view = t.view()?;
    at.read(view, &key(group, k), |v| v.map(<[u8]>::to_vec))
        .await
}

#[test]
fn nothing_is_left_of_a_transaction_that_ended() {
    run(async {
        let (mut w, leaders) = apart(3);
        for groups in [&[2][..], &[2, 3], &[1], &[1, 2], &[]] {
            for commits in [true, false] {
                let t = begin(&w, leaders[0], ReadCommitted);
                for g in 1..=3 {
                    w.until(read(&t, g, "a")).await.unwrap();
                }
                for &g in groups {
                    w.until(write(&t, g, "a", b"1")).await.unwrap();
                }
                if commits {
                    assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed));
                }
                drop(t);
                w.run(Duration::from_millis(300));
                for g in 1..=3 {
                    let s = w.store(leaders[g as usize - 1], g);
                    assert_eq!(s.oldest_view(), Ok(None), "{groups:?} {commits} in {g}");
                }
            }
        }
    });
}

async fn size(t: &Txn, group: u64) -> Result<u64, StoreError> {
    let (from, to) = (key(group, "a"), key(group, "z"));
    let (from, to) = (Included(&from[..]), Excluded(&to[..]));
    t.size_at(group, from, to).await
}

/// A group may hear of a commit only after the client.
#[test]
fn what_was_committed_in_several_groups_has_its_size_in_each() {
    run(async {
        let (mut w, leaders) = apart(3);
        let mut last = [0; 3];
        for _ in 0..20 {
            let t = begin(&w, leaders[0], ReadCommitted);
            for g in 1..=3 {
                w.until(write(&t, g, "a", &[7; 100])).await.unwrap();
            }
            assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed));
            let sizes = begin(&w, leaders[0], ReadCommitted);
            for g in 1..=3 {
                let now = w.until(size(&sizes, g)).await.unwrap();
                let before = std::mem::replace(&mut last[g as usize - 1], now);
                assert!(now >= before + 100, "{before} and then {now} in {g}");
            }
        }
    });
}

#[test]
fn a_group_that_lost_its_leader_fails_the_transaction_and_not_the_session() {
    run(async {
        for reads in [true, false] {
            let (mut w, leaders) = apart(3);
            let t = begin(&w, leaders[0], ReadCommitted);
            w.until(write(&t, 1, "a", b"1")).await.unwrap();
            w.until(write(&t, 2, "a", b"1")).await.unwrap();
            let sizes = begin(&w, leaders[0], ReadCommitted);
            assert_eq!(w.until(size(&sizes, 2)).await, Ok(0), "none is committed");
            // Another node leads the group, and this one goes on, and its pipes with it.
            let now = w.time.ms();
            w.nodes.get_mut(&leaders[1]).unwrap().held_until = now + 4_000;
            w.run(Duration::from_secs(5));
            assert_ne!(w.elect(2), leaders[1]);
            assert_eq!(w.serving(1), [leaders[0]], "the session's group goes on");
            if reads {
                assert_eq!(w.until(read(&t, 2, "a")).await, Err(GONE));
                assert_eq!(w.until(t.commit()).await, Ok(Ended::RolledBack));
            } else {
                let e = w.until(t.commit()).await.unwrap_err();
                assert_eq!(e.sqlstate(), "40001");
            }
            assert_eq!(w.until(size(&sizes, 2)).await, Err(GONE));
            assert_eq!(w.until(size(&sizes, 1)).await, Ok(0));
            let next = begin(&w, leaders[0], ReadCommitted);
            assert_eq!(w.until(read(&next, 1, "a")).await, Ok(None));
            assert_eq!(w.until(read(&next, 2, "a")).await, Ok(None));
        }
    });
}

/// `f`, while the world and tokio's timers go on together, a millisecond at a time.
async fn in_step<T>(w: &mut World, f: impl Future<Output = T>) -> T {
    let mut f = pin!(f);
    loop {
        tokio::select! {
            biased;
            r = &mut f => return r,
            () = tokio::time::sleep(Duration::from_millis(1)) => w.step(),
        }
    }
}

#[test]
fn a_transaction_waits_for_a_group_to_have_a_leader() {
    // Who has the group when the transaction begins: nobody, or a node that does not serve it yet,
    // the session's or another.
    let mut found = [0; 3];
    for seed in 0..60 {
        run(async {
            tokio::time::pause();
            let (mut w, leaders) = world(seed, 2);
            let [home, lost] = leaders[..] else { panic!() };
            if home == lost {
                return;
            }
            w.crash(lost);
            let store = w.store(home, 2);
            while store.leader().is_some() {
                w.step();
            }
            if seed % 4 > 0 {
                while store.leader().is_none() {
                    w.step();
                }
            }
            assert!(w.serving(2).is_empty());
            let who = store.leader().map_or(0, |l| 1 + usize::from(l != home));
            found[who] += 1;
            let t = begin(&w, home, ReadCommitted);
            let wrote = in_step(&mut w, write(&t, 2, "a", b"1")).await;
            assert_eq!(wrote, Ok(()), "{who}");
            assert_eq!(in_step(&mut w, t.commit()).await, Ok(Ended::Committed));
        });
    }
    assert!(found.iter().all(|n| *n > 0), "{found:?}");
}

#[test]
fn a_transaction_does_not_wait_for_a_leader_for_ever() {
    run(async {
        tokio::time::pause();
        let (mut w, leaders) = apart(3);
        let t = begin(&w, leaders[0], ReadCommitted);
        leaders[1..].iter().for_each(|n| w.crash(*n));
        while w.store(leaders[0], 2).leader().is_some() {
            w.step();
        }
        let since = w.time.ms();
        assert_eq!(in_step(&mut w, read(&t, 2, "a")).await, Err(GONE));
        let took = w.time.ms() - since;
        assert!((5_000..5_200).contains(&took), "{took}");
    });
}

#[test]
fn a_lock_needs_no_snapshot() {
    run(async {
        let (mut w, leaders) = apart(3);
        // The view of an earlier statement, which another group's new leader cannot give.
        let t = begin(&w, leaders[0], ReadCommitted);
        w.until(read(&t, 1, "a")).await.unwrap();
        let other = begin(&w, leaders[0], ReadCommitted);
        w.until(write(&other, 2, "a", b"1")).await.unwrap();
        w.until(other.commit()).await.unwrap();
        w.crash(leaders[1]);
        w.elect(2);
        let lock = async {
            let at = t.at(2).await?;
            at.lock_object(&key(2, "lock"), LockMode::Share).await
        };
        assert_eq!(w.until(lock).await, Ok(()));
        t.statement().unwrap();
        let now = w.until(read(&t, 2, "a")).await;
        assert_eq!(now, Ok(Some(b"1".to_vec())));
        assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed));
    });
}

#[test]
fn what_waits_behind_an_operation_is_bounded() {
    run(async {
        for (writes, goes_on) in [(3, true), (20, false)] {
            let (mut w, leaders) = apart(3);
            let (holder, k) = (begin(&w, leaders[0], ReadCommitted), key(2, "lock"));
            let held = async {
                let at = holder.at(2).await?;
                at.lock_object(&k, LockMode::Update).await
            };
            w.until(held).await.unwrap();
            let t = begin(&w, leaders[0], ReadCommitted);
            w.until(read(&t, 2, "a")).await.unwrap();
            let (time, mut holder) = (w.time.clone(), Some(holder));
            let free = time.ms() + 50;
            let locked = async {
                let at = &t.at(2).await.unwrap();
                let mut lock = pin!(at.lock_object(&k, LockMode::Share));
                let mut wrote: Vec<_> = (0..writes)
                    .map(|i| {
                        Box::pin(async move {
                            let k = key(2, format!("{i}"));
                            at.write(&k, Some(&[7; 1_000_000])).await
                        })
                    })
                    .collect();
                // All are asked for while the first waits.
                poll_fn(|cx| {
                    let locked = lock.as_mut().poll(cx);
                    if locked.is_pending() {
                        wrote.retain_mut(|r| r.as_mut().poll(cx).is_pending());
                    }
                    if time.ms() >= free {
                        holder = None;
                    }
                    locked
                })
                .await
            };
            let locked = w.until(locked).await;
            assert_eq!(locked, if goes_on { Ok(()) } else { Err(GONE) }, "{writes}");
        }
    });
}

/// Three nodes with an object store, of which one that does not lead group 1 leads group 2, whose
/// rows are in files.
async fn with_files() -> (World, u64) {
    for seed in 0..50 {
        let mut w = World::new(seed, 3, 2);
        (w.cell, w.settings) = (Some(Cell::default()), small());
        w.settings.clock_error = Some(ERROR);
        w.settings.txn.several_groups = true;
        w.start_all();
        let (one, two) = (w.elect(1), w.elect(2));
        if one == two {
            continue;
        }
        let t = begin(&w, one, ReadCommitted);
        for i in 0..200 {
            let k = format!("{i:03}");
            w.until(write(&t, 2, &k, &[7; 1_000])).await.unwrap();
        }
        assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed));
        w.run(Duration::from_secs(1));
        let s = w.store(two, 2);
        w.until(s.maintain()).await.unwrap();
        return (w, one);
    }
    panic!("no such seed");
}

#[test]
fn rows_read_ahead_that_nobody_wants_fail_nothing() {
    run(async {
        for wants in [false, true] {
            let (mut w, one) = with_files().await;
            let t = begin(&w, one, ReadCommitted);
            let mut chunk = Chunk::new();
            let ends = (key(2, "000"), key(2, "999"));
            let scan = async |chunk: &mut Chunk| {
                let at = t.at(2).await?;
                let view = t.view()?;
                let ends = (Included(&ends.0[..]), Included(&ends.1[..]));
                at.scan(view, ends.0, ends.1, chunk).await
            };
            w.until(scan(&mut chunk)).await.unwrap();
            assert!(chunk.more());
            w.cell.as_ref().unwrap().objects.set_faults(Faults {
                server_error: 1.0,
                ..Faults::NONE
            });
            // The next chunk is on its way, and fails.
            for _ in 0..300 {
                w.step();
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            if wants {
                let r = w.until(scan(&mut chunk)).await;
                assert!(matches!(r, Err(StoreError::Files(_))), "{r:?}");
                drop(chunk);
                let r = w.until(write(&t, 1, "a", b"1")).await;
                assert_eq!(r, Err(TxnError::InFailedTransaction.into()));
                assert_eq!(w.until(t.commit()).await, Ok(Ended::RolledBack));
            } else {
                drop(chunk);
                w.until(write(&t, 1, "a", b"1")).await.unwrap();
                assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed));
            }
        }
    });
}
