//! Many rows of a database on another node are locked as those of one here are, in a few messages.

#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod cluster;
mod common;
mod spanning;

use std::sync::atomic::Ordering::Relaxed;

use cluster::World;
use common::run;
use pscale_store::{Ended, Txn};
use pscale_txn::Isolation::ReadCommitted;
use pscale_txn::{Current, IfHeld, LockMode, RowOp, RowOps, View};
use spanning::{apart, begin, key};

const MODE: LockMode = LockMode::Update;
const ROWS: usize = 3_000;
const WANTS: [usize; 5] = [1, 33, 100, 1_500, usize::MAX];

fn row(i: usize) -> Vec<u8> {
    key(2, format!("{i:05}"))
}

fn locks(rows: impl Iterator<Item = usize>) -> RowOps {
    let mut ops = RowOps::default();
    rows.for_each(|i| ops.push(RowOp::Lock(&row(i), MODE)));
    ops
}

/// What `t` is told of `ops`, and how many messages went between nodes for that.
async fn lock(w: &mut World, t: &Txn, ops: &RowOps, how: (IfHeld, usize)) -> (Vec<Current>, u64) {
    let v = t.view().unwrap();
    let at = w.until(t.at(2)).await.unwrap();
    let before = w.net.lock().unwrap().pipes.sent.load(Relaxed);
    let found = w.until(at.lock_rows(v, ops, how)).await.unwrap();
    let after = w.net.lock().unwrap().pipes.sent.load(Relaxed);
    (found, after - before)
}

/// What it is to be told if another has the rows that `taken` says.
fn expected(
    ops: usize,
    taken: &dyn Fn(usize) -> bool,
    (held, want): (IfHeld, usize),
) -> Vec<Current> {
    let (mut found, mut left) = (Vec::new(), want);
    for i in 0..ops {
        if left == 0 {
            break;
        }
        if taken(i) {
            found.push(Current::Held);
            if held == IfHeld::Stop {
                break;
            }
        } else {
            found.push(Current::Same);
            left -= 1;
        }
    }
    found
}

#[test]
fn rows_there_are_locked_as_those_here_are() {
    run(async {
        let (mut w, leaders) = apart(3);
        let t = begin(&w, leaders[0], ReadCommitted);
        let write = async {
            t.view().unwrap();
            let at = t.at(2).await.unwrap();
            for i in 0..ROWS {
                at.write(&row(i), Some(b"0")).await.unwrap();
            }
            t.commit().await
        };
        assert_eq!(w.until(write).await, Ok(Ended::Committed));
        let all = locks(0..ROWS);
        // Which another has, and how many questions it takes to skip those or to stop at one, for each of
        // `WANTS`: at first about as many rows are asked for as are wanted, then more.
        type Case<'a> = (&'a dyn Fn(usize) -> bool, [[u64; 5]; 2]);
        let cases: [Case; 5] = [
            (&|_| false, [[1, 1, 1, 2, 3], [1, 1, 1, 2, 3]]),
            (&|i| i % 7 == 3, [[1, 2, 2, 2, 3], [1; 5]]),
            (&|i| (40..2_900).contains(&i), [[1, 1, 5, 3, 3], [1; 5]]),
            (&|i| i == 1_500, [[1, 1, 1, 2, 3], [1, 1, 1, 2, 2]]),
            // The last of a question.
            (&|i| i == 1_023, [[1, 1, 1, 2, 3], [1; 5]]),
        ];
        for (taken, asks) in cases {
            let other = begin(&w, leaders[0], ReadCommitted);
            let theirs = locks((0..ROWS).filter(|i| taken(*i)));
            let (found, _) = lock(&mut w, &other, &theirs, (IfHeld::Wait, usize::MAX)).await;
            assert!(found.iter().all(|c| *c == Current::Same));
            for (held, asks) in [IfHeld::Skip, IfHeld::Stop].into_iter().zip(asks) {
                for (want, asks) in WANTS.into_iter().zip(asks) {
                    let how = (held, want);
                    let expect = expected(ROWS, taken, how);
                    let t = begin(&w, leaders[0], ReadCommitted);
                    let (found, sent) = lock(&mut w, &t, &all, how).await;
                    assert!(
                        found == expect,
                        "{how:?}: {} of {}",
                        found.len(),
                        expect.len()
                    );
                    assert_eq!(sent, 2 * asks, "{how:?}");
                    // Those behind the last are free.
                    let next = begin(&w, leaders[0], ReadCommitted);
                    let rest = locks((found.len()..ROWS).filter(|i| !taken(*i)));
                    let (free, _) = lock(&mut w, &next, &rest, (IfHeld::Stop, usize::MAX)).await;
                    assert!(free.iter().all(|c| *c == Current::Same));
                    next.rollback();
                    t.rollback();
                }
            }
            other.rollback();
        }
    });
}

/// How many of `ops` from `from` on are done for `t`, whose statement sees `v`, and how many messages went
/// for that.
async fn done(w: &mut World, (t, v): (&Txn, View), ops: &RowOps, from: usize) -> (usize, u64) {
    let at = w.until(t.at(2)).await.unwrap();
    let sent = |w: &World| w.net.lock().unwrap().pipes.sent.load(Relaxed);
    let before = sent(w);
    let (done, r) = w.until(at.run_rows(v, ops, from)).await;
    r.unwrap();
    (done, sent(w) - before)
}

/// `ON CONFLICT` asks whether the row in the way is as it was seen.
#[test]
fn rows_there_are_as_they_were_seen_or_not() {
    run(async {
        let (mut w, leaders) = apart(3);
        let mut puts = RowOps::default();
        let mut seen = RowOps::default();
        for i in 0..ROWS {
            puts.push(RowOp::Put(&row(i), b"0"));
            seen.push(RowOp::Seen(&row(i)));
        }
        let t = begin(&w, leaders[0], ReadCommitted);
        let v = t.view().unwrap();
        assert_eq!(done(&mut w, (&t, v), &puts, 0).await.0, ROWS);
        // Not as the statement saw them that wrote them, but as the next does.
        assert_eq!(done(&mut w, (&t, v), &seen, 0).await, (0, 2));
        let v = t.view().unwrap();
        assert_eq!(done(&mut w, (&t, v), &seen, 0).await, (ROWS, 2 * 3));
        assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed));

        let t = begin(&w, leaders[0], ReadCommitted);
        let v = t.view().unwrap();
        // After a stop, few at first.
        assert_eq!(done(&mut w, (&t, v), &seen, 5).await, (ROWS, 2 * 6));
        let other = begin(&w, leaders[0], ReadCommitted);
        let theirs = other.view().unwrap();
        let mut put = RowOps::default();
        put.push(RowOp::Put(&row(1_500), b"1"));
        assert_eq!(done(&mut w, (&other, theirs), &put, 0).await.0, 1);
        assert_eq!(done(&mut w, (&t, v), &seen, 0).await, (1_500, 2 * 2));
        assert_eq!(w.until(other.commit()).await, Ok(Ended::Committed));
        assert_eq!(done(&mut w, (&t, v), &seen, 0).await.0, 1_500);
        assert_eq!(done(&mut w, (&t, v), &seen, 1_501).await.0, ROWS);
    });
}
