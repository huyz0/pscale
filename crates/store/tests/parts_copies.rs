//! Locks of rows that have a copy in each group: who excludes whom, wherever they ask, and what is not asked
//! for (AC-106 to AC-108).

#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod cluster;
mod common;
mod spanning;

use std::pin::{Pin, pin};
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use cluster::World;
use common::run;
use pscale_raft::NodeId;
use pscale_store::{At, Ended, Limits, StoreError, Txn};
use pscale_txn::Isolation::ReadCommitted;
use pscale_txn::{Added, Current, IfHeld, LockMode, RowOp, RowOps, SheetWriter, TxnError};
use spanning::{apart, begin, begin_with, key};

const GROUPS: [u64; 3] = [1, 2, 3];

/// A row of the table with copies.
fn row(k: &str) -> Vec<u8> {
    key(9, k)
}

async fn copies(t: &Txn) -> At<'_> {
    t.at_all(&GROUPS, || key(9, "")).await.unwrap()
}

/// A world with the rows `a`, `b` and `c`.
async fn begun() -> (World, NodeId) {
    let (mut w, leaders) = apart(3);
    let t = begin(&w, leaders[0], ReadCommitted);
    t.view().unwrap();
    let fill = async {
        for k in ["a", "b", "c"] {
            let at = copies(&t).await;
            at.write(&row(k), Some(b"0")).await.unwrap();
        }
        t.commit().await
    };
    assert_eq!(w.until(fill).await, Ok(Ended::Committed));
    (w, leaders[0])
}

/// What `f` answers within a tenth of a second.
async fn soon<F: Future>(w: &mut World, mut f: Pin<&mut F>) -> Option<F::Output> {
    let mut cx = Context::from_waker(Waker::noop());
    for _ in 0..100 {
        if let Poll::Ready(r) = f.as_mut().poll(&mut cx) {
            return Some(r);
        }
        w.step();
        tokio::task::yield_now().await;
    }
    None
}

async fn lock(t: &Txn, k: &str, mode: LockMode) -> Result<Current, StoreError> {
    let view = t.view()?;
    copies(t).await.lock_current(view, &row(k), mode).await
}

/// Whether a row of `group` may refer to the row `k`.
async fn refer(t: &Txn, group: u64, k: &str) -> Result<bool, StoreError> {
    let view = t.view()?;
    let at = t.at(group).await?;
    at.refer(view, &row(k), None).await
}

async fn delete(t: &Txn, k: &str) -> Result<Ended, StoreError> {
    let now = lock(t, k, LockMode::Update).await?;
    assert_eq!(now, Current::Same);
    copies(t).await.write(&row(k), None).await?;
    t.commit().await
}

/// AC-106: who writes in one group and refers to a row there commits in that group alone.
#[test]
fn a_check_takes_the_copy_at_hand() {
    run(async {
        let (mut w, home) = begun().await;
        for group in GROUPS {
            let t = begin(&w, home, ReadCommitted);
            let write = async {
                assert_eq!(refer(&t, group, "a").await, Ok(true));
                let at = t.at(group).await.unwrap();
                at.write(&key(group, "child"), Some(b"a")).await.unwrap();
            };
            w.until(write).await;
            w.run(Duration::from_millis(50));
            let before = w.net.lock().unwrap().across;
            assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed));
            w.run(Duration::from_millis(50));
            assert_eq!(w.net.lock().unwrap().across, before, "group {group}");
        }
        // Where it writes the row itself, all have a say.
        let t = begin(&w, home, ReadCommitted);
        let before = w.net.lock().unwrap().across;
        assert_eq!(w.until(delete(&t, "b")).await, Ok(Ended::Committed));
        assert!(w.net.lock().unwrap().across > before);
    });
}

/// AC-106: a `DELETE` waits for those that refer to the row, whichever copy they asked, and they for it.
#[test]
fn a_delete_and_a_check_never_both_commit() {
    run(async {
        for group in GROUPS {
            let (mut w, home) = begun().await;
            let child = begin(&w, home, ReadCommitted);
            assert_eq!(w.until(refer(&child, group, "a")).await, Ok(true));
            let parent = begin(&w, home, ReadCommitted);
            let mut gone = pin!(delete(&parent, "a"));
            assert_eq!(soon(&mut w, gone.as_mut()).await, None);
            assert_eq!(w.until(child.commit()).await, Ok(Ended::Committed));
            assert_eq!(w.until(gone).await, Ok(Ended::Committed));

            let parent = begin(&w, home, ReadCommitted);
            let now = w.until(lock(&parent, "b", LockMode::Update)).await;
            assert_eq!(now, Ok(Current::Same));
            let child = begin(&w, home, ReadCommitted);
            let mut there = pin!(refer(&child, group, "b"));
            assert_eq!(soon(&mut w, there.as_mut()).await, None);
            let end = async {
                copies(&parent).await.write(&row("b"), None).await.unwrap();
                parent.commit().await
            };
            assert_eq!(w.until(end).await, Ok(Ended::Committed));
            assert_eq!(w.until(there).await, Ok(false));
        }
    });
}

/// AC-107: a writer that waits for one that refers to the row has no copy that the other then asks for.
#[test]
fn who_waits_is_in_nobodys_way() {
    run(async {
        for group in GROUPS {
            let (mut w, home) = begun().await;
            let first = begin(&w, home, ReadCommitted);
            assert_eq!(w.until(refer(&first, group, "a")).await, Ok(true));
            let second = begin(&w, home, ReadCommitted);
            let mut waits = pin!(lock(&second, "a", LockMode::Update));
            assert_eq!(soon(&mut w, waits.as_mut()).await, None);
            // It refers to the row at the other copies, and then changes it.
            for other in GROUPS {
                assert_eq!(w.until(refer(&first, other, "a")).await, Ok(true));
            }
            let end = async {
                let now = lock(&first, "a", LockMode::Update).await;
                assert_eq!(now, Ok(Current::Same));
                copies(&first).await.write(&row("a"), Some(b"1")).await?;
                first.commit().await
            };
            assert_eq!(w.until(end).await, Ok(Ended::Committed));
            let now = w.until(waits).await;
            assert_eq!(now, Ok(Current::Changed(row("a").into())), "group {group}");
        }
    });
}

/// AC-107: writers of one row take turns, and two that take two rows in turn are in each other's way.
#[test]
fn writers_deadlock_where_postgres_has_it() {
    run(async {
        let (mut w, home) = begun().await;
        let limits = Limits {
            deadlock: Duration::from_millis(5),
            ..Limits::default()
        };
        let new = |w: &World| begin_with(w, home, ReadCommitted, limits);
        let all: Vec<_> = (0..4).map(|_| new(&w)).collect();
        let mut turns: Vec<_> = { all.iter() }
            .map(|t| {
                Box::pin(async {
                    let now = lock(t, "a", LockMode::Update).await;
                    now.and(t.commit().await)
                })
            })
            .collect();
        for t in &mut turns {
            assert_eq!(w.until(t).await, Ok(Ended::Committed));
        }

        let (one, other) = (new(&w), new(&w));
        let locked = Ok(Current::Same);
        assert_eq!(w.until(lock(&one, "a", LockMode::Update)).await, locked);
        assert_eq!(w.until(lock(&other, "b", LockMode::Update)).await, locked);
        let mut waits = pin!(lock(&one, "b", LockMode::Update));
        // Longer than it takes to look for a cycle, which is not there yet.
        assert_eq!(soon(&mut w, waits.as_mut()).await, None);
        let mut back = pin!(lock(&other, "a", LockMode::Update));
        let deadlock = Err(StoreError::Txn(TxnError::Deadlock));
        let lost = soon(&mut w, back.as_mut()).await;
        let won = match lost {
            Some(r) => {
                assert_eq!(r, deadlock);
                other.rollback();
                w.until(waits).await
            }
            None => {
                assert_eq!(w.until(waits).await, deadlock);
                one.rollback();
                w.until(back).await
            }
        };
        assert_eq!(won, locked);
    });
}

/// AC-108: `FOR UPDATE`, with `NOWAIT` and `SKIP LOCKED`, meets another's and a foreign key's check.
#[test]
fn a_row_locked_at_one_copy_is_passed() {
    run(async {
        let (mut w, home) = begun().await;
        let mut all = RowOps::default();
        for k in ["a", "b", "c"] {
            all.push(RowOp::Lock(&row(k), LockMode::Update));
        }
        let (same, held) = (Current::Same, Current::Held);
        // Another's lock of `b`: at all copies, or a check at one.
        for group in [None, Some(1), Some(2), Some(3)] {
            let other = begin(&w, home, ReadCommitted);
            match group {
                None => {
                    let now = w.until(lock(&other, "b", LockMode::Update)).await;
                    assert_eq!(now, Ok(Current::Same));
                    let t = begin(&w, home, ReadCommitted);
                    let mut waits = pin!(lock(&t, "b", LockMode::Update));
                    assert_eq!(soon(&mut w, waits.as_mut()).await, None);
                }
                Some(group) => {
                    assert_eq!(w.until(refer(&other, group, "b")).await, Ok(true));
                }
            }
            w.run(Duration::from_millis(50));
            for (how, found) in [
                (
                    (IfHeld::Skip, usize::MAX),
                    vec![same.clone(), held.clone(), same.clone()],
                ),
                (
                    (IfHeld::Skip, 2),
                    vec![same.clone(), held.clone(), same.clone()],
                ),
                ((IfHeld::Skip, 1), vec![same.clone()]),
                ((IfHeld::Stop, usize::MAX), vec![same.clone(), held.clone()]),
            ] {
                let t = begin(&w, home, ReadCommitted);
                let view = t.view().unwrap();
                let at = w.until(copies(&t)).await;
                let now = w.until(at.lock_rows(view, &all, how)).await.unwrap();
                assert_eq!(now, found, "{how:?} {group:?}");
                // Whoever refers to one that it has waits, at each copy; the one it did not get is nobody's.
                for g in GROUPS {
                    if how.0 == IfHeld::Skip {
                        let next = begin(&w, home, ReadCommitted);
                        let mut there = pin!(refer(&next, g, "a"));
                        assert_eq!(soon(&mut w, there.as_mut()).await, None);
                    }
                    if group.is_some() {
                        let next = begin(&w, home, ReadCommitted);
                        assert_eq!(w.until(refer(&next, g, "b")).await, Ok(true));
                    }
                }
                drop(at);
                t.rollback();
                w.run(Duration::from_millis(50));
            }
            other.rollback();
            w.run(Duration::from_millis(50));
        }
    });
}

/// A row that a transaction let go of is nobody's, though the nodes that have its copies have still to do what
/// their parts of it were told: it is not passed.
#[test]
fn a_row_that_was_let_go_is_not_passed() {
    run(async {
        let (mut w, home) = begun().await;
        for how in [IfHeld::Skip, IfHeld::Stop] {
            for by in ["commit", "rollback", "savepoint"] {
                let other = begin(&w, home, ReadCommitted);
                let start = other.savepoint().unwrap();
                let now = w.until(lock(&other, "b", LockMode::Update)).await;
                assert_eq!(now, Ok(Current::Same));
                w.starve_parts(30);
                let mut kept = None;
                match by {
                    "commit" => assert_eq!(w.until(other.commit()).await, Ok(Ended::Committed)),
                    "rollback" => other.rollback(),
                    _ => {
                        other.rollback_to(start).unwrap();
                        kept = Some(other);
                    }
                }
                // What was said has come, as it would on one connection, and nobody read it.
                w.run(Duration::from_millis(10));
                let mut all = RowOps::default();
                let rows = ["a", "b"].map(row);
                rows.iter()
                    .for_each(|k| all.push(RowOp::Lock(k, LockMode::Update)));
                let t = begin(&w, home, ReadCommitted);
                let view = t.view().unwrap();
                let at = w.until(copies(&t)).await;
                let now = w.until(at.lock_rows(view, &all, (how, usize::MAX))).await;
                assert_eq!(now, Ok(vec![Current::Same; 2]), "{how:?} after {by}");
                drop((at, kept));
                t.rollback();
                w.run(Duration::from_millis(50));
            }
        }
    });
}

/// A write that comes to one copy and not to another is not done, and its transaction cannot commit.
#[test]
fn a_write_that_a_copy_did_not_get_is_not_done() {
    run(async {
        let (mut w, leaders) = apart(3);
        let t = begin(&w, leaders[0], ReadCommitted);
        let view = t.view().unwrap();
        // All parts are open.
        let put = async {
            let at = copies(&t).await;
            at.write(&row("a"), Some(b"0")).await.unwrap();
        };
        w.until(put).await;
        w.crash(leaders[2]);
        let (b, c) = (row("b"), row("c"));
        let mut ops = RowOps::default();
        ops.push(RowOp::Insert(&b, b"1"));
        ops.push(RowOp::Insert(&c, b"1"));
        let ask = async { copies(&t).await.run_rows(view, &ops, 0).await };
        let (done, r) = w.until(ask).await;
        assert_eq!(r.unwrap_err().sqlstate(), "40001");
        assert!(done < ops.len(), "{done} were done");
        assert_ne!(w.until(t.commit()).await, Ok(Ended::Committed));
    });
}

/// Rows in one piece: too few for a sheet, and in groups where they go one by one. The first that
/// the transaction has already is told, and all are written where it has none.
#[test]
fn a_piece_of_rows_tells_which_is_there() {
    run(async {
        let (mut w, home) = begun().await;
        let new = |of: u64| {
            let mut s = SheetWriter::default();
            for k in ["a1", "a2", "b", "b1", "c1"] {
                assert_eq!(s.push(&key(of, k), b"1"), Added::Yes);
            }
            Arc::new(s.take().unwrap())
        };
        let t = begin(&w, home, ReadCommitted);
        let fill = async {
            let view = t.view()?;
            let at = copies(&t).await;
            at.write(&row("b"), Some(b"own")).await?;
            let there = at.write_sheet(view, &new(9)).await?;
            assert_eq!(there, Some(2));
            for group in GROUPS {
                let at = t.at(group).await?;
                let (own, view) = (new(group), t.view()?);
                assert_eq!(at.write_sheet(view, &own).await?, None);
                assert_eq!(at.write_sheet(view, &own).await?, Some(0));
            }
            t.commit().await
        };
        assert_eq!(w.until(fill).await, Ok(Ended::Committed));
        let t = begin(&w, home, ReadCommitted);
        let look = async {
            for group in GROUPS {
                let view = t.view().unwrap();
                let at = t.at(group).await.unwrap();
                let is_there = at.read(view, &key(group, "c1"), |v| v.is_some()).await;
                assert_eq!(is_there, Ok(true), "group {group}");
            }
        };
        w.until(look).await;
    });
}
