//! Transactions with parts in groups that other nodes lead.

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
use pscale_raft::NodeId;
use pscale_store::{At, Ended, Limits, StoreError, Txn};
use pscale_txlog::GroupId;
use pscale_txn::Isolation::{ReadCommitted, RepeatableRead};
use pscale_txn::{Current, Insert, LockMode, TxnError, View};
use spanning::{apart, begin, begin_with, key};

type Row = Option<Vec<u8>>;

async fn get(at: &At<'_>, view: View, k: &[u8]) -> Result<Row, StoreError> {
    at.read(view, k, |v| v.map(<[u8]>::to_vec)).await
}

/// What a new transaction sees under `key(g, "a")` of each group.
async fn seen(w: &mut World, node: NodeId, groups: u64) -> Vec<Row> {
    let t = begin(w, node, ReadCommitted);
    let read = async {
        let v = t.view().unwrap();
        let mut all = Vec::new();
        for g in 1..=groups {
            all.push(get(&t.at(g).await.unwrap(), v, &key(g, "a")).await.unwrap());
        }
        all
    };
    w.until(read).await
}

/// `v` in `key(g, "a")` of each of `groups`.
async fn write(w: &mut World, t: &Txn, groups: &[GroupId], v: &[u8]) {
    let writes = async {
        t.view().unwrap();
        for &g in groups {
            t.at(g)
                .await
                .unwrap()
                .write(&key(g, "a"), Some(v))
                .await
                .unwrap();
        }
    };
    w.until(writes).await;
}

#[test]
fn a_transaction_commits_in_every_group_it_wrote() {
    run(async {
        let (mut w, leaders) = apart(3);
        for groups in [&[1, 2, 3][..], &[2, 3], &[3], &[1, 2], &[1], &[]] {
            let v = format!("{groups:?}").into_bytes();
            let t = begin(&w, leaders[0], ReadCommitted);
            write(&mut w, &t, groups, &v).await;
            // It reads its own, and nobody else does.
            let now = seen(&mut w, leaders[0], 3).await;
            assert!(!now.contains(&Some(v.clone())));
            let own = async {
                let view = t.view().unwrap();
                for g in 1..=3 {
                    let row = get(&t.at(g).await.unwrap(), view, &key(g, "a"))
                        .await
                        .unwrap();
                    assert_eq!(row == Some(v.clone()), groups.contains(&g));
                }
            };
            w.until(own).await;
            let sent = |w: &World| {
                let n = w.net.lock().unwrap();
                (n.across, n.late, n.pipes.left_later.load(Relaxed))
            };
            let before = sent(&w);
            assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed));
            let now = seen(&mut w, leaders[0], 3).await;
            for g in 1..=3u64 {
                assert_eq!(now[g as usize - 1] == Some(v.clone()), groups.contains(&g));
            }
            w.run(Duration::from_millis(400));
            // Prepare, yes, commit and acknowledged, for each but the one that decides. Nobody
            // waits for the last.
            let (said, late, left) = sent(&w);
            let others = (groups.len() as u64).saturating_sub(1);
            assert_eq!(
                (said - before.0, late - before.1),
                (4 * others, others),
                "{groups:?}"
            );
            // It looked at both groups elsewhere, and nobody waits for it to leave them once it
            // committed in one.
            let elsewhere = groups.iter().any(|g| *g != 1);
            assert_eq!(left - before.2, if elsewhere { 2 } else { 0 }, "{groups:?}");
        }
    });
}

#[test]
fn a_transaction_ends_in_every_group_without_a_trace() {
    run(async {
        let (mut w, leaders) = apart(3);
        for how in 0..3 {
            let t = begin(&w, leaders[0], RepeatableRead);
            write(&mut w, &t, &[1, 2, 3], b"x").await;
            match how {
                0 => t.rollback(),
                1 => drop(t),
                _ => {
                    t.fail_statement().unwrap();
                    assert_eq!(w.until(t.commit()).await, Ok(Ended::RolledBack));
                }
            }
            w.run(Duration::from_millis(20));
            // Nobody waits for its locks.
            let t = begin(&w, leaders[0], ReadCommitted);
            write(&mut w, &t, &[1, 2, 3], b"y").await;
            t.rollback();
            assert_eq!(seen(&mut w, leaders[0], 3).await, [None, None, None]);
        }
    });
}

#[test]
fn a_part_that_comes_late_is_inside_the_savepoints() {
    run(async {
        let (mut w, leaders) = apart(3);
        let t = begin(&w, leaders[0], ReadCommitted);
        write(&mut w, &t, &[1, 2], b"0").await;
        let outer = t.savepoint().unwrap();
        let inner = t.savepoint().unwrap();
        write(&mut w, &t, &[1, 2, 3], b"1").await;
        t.release(inner).unwrap();
        t.rollback_to(outer).unwrap();
        assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed));
        let zero = Some(b"0".to_vec());
        let now = seen(&mut w, leaders[0], 3).await;
        assert_eq!(now, [zero.clone(), zero, None]);
    });
}

const LONG: Duration = Duration::from_secs(20);

fn waits(deadlock: Duration, lock: Option<Duration>) -> Limits {
    Limits {
        deadlock,
        lock,
        session: None,
        prompt: false,
    }
}

async fn lock(t: &Txn, group: GroupId) -> Result<(), StoreError> {
    let at = t.at(group).await?;
    at.lock_object(&key(group, "a"), LockMode::Update).await
}

#[test]
fn a_wait_in_another_group_ends_as_one_here() {
    run(async {
        let (mut w, leaders) = apart(3);
        // In a group led by another node, and in the session's own.
        for g in [2, 1] {
            let first = begin(&w, leaders[0], ReadCommitted);
            w.until(lock(&first, g)).await.unwrap();
            // With its time.
            let short = waits(LONG, Some(Duration::from_millis(20)));
            let t = begin_with(&w, leaders[0], ReadCommitted, short);
            assert_eq!(w.until(lock(&t, g)).await, Err(StoreError::LockTimeout));
            // With a cancel, after which the transaction goes on.
            let t = begin_with(&w, leaders[0], ReadCommitted, waits(LONG, None));
            let s = t.savepoint().unwrap();
            {
                let mut waiting = std::pin::pin!(lock(&t, g));
                assert_eq!(common::poll_pinned(waiting.as_mut()), None);
                w.run(Duration::from_millis(20));
                assert_eq!(common::poll_pinned(waiting.as_mut()), None);
            }
            t.fail_statement().unwrap();
            t.rollback_to(s).unwrap();
            // With the lock: nobody else is in the queue before it.
            let mut waiting = Box::pin(lock(&t, g));
            assert_eq!(common::poll_pinned(waiting.as_mut()), None);
            w.run(Duration::from_millis(20));
            first.rollback();
            assert_eq!(w.until(waiting).await, Ok(()));
            assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed));
        }
    });
}

/// The victim lets go of what it had.
async fn after(
    t: &Txn,
    wait: impl Future<Output = Result<(), StoreError>>,
) -> Result<(), StoreError> {
    let r = wait.await;
    if r.is_err() {
        t.rollback();
    }
    r
}

#[test]
fn a_deadlock_between_groups_ends() {
    run(async {
        let (mut w, leaders) = apart(3);
        let soon = waits(Duration::from_millis(5), None);
        // Sessions on two nodes: each its own group first, then the other's.
        let a = begin_with(&w, leaders[0], ReadCommitted, soon);
        let b = begin_with(&w, leaders[0], ReadCommitted, soon);
        w.until(lock(&a, 2)).await.unwrap();
        w.until(lock(&b, 3)).await.unwrap();
        let both = async { tokio::join!(after(&a, lock(&a, 3)), after(&b, lock(&b, 2))) };
        let (x, y) = w.until(both).await;
        let dead = Err(StoreError::Txn(TxnError::Deadlock));
        assert!(
            (x, y) == (dead, Ok(())) || (x, y) == (Ok(()), dead),
            "{x:?} {y:?}"
        );
    });
}

#[test]
fn a_row_operation_in_another_group_answers_as_here() {
    run(async {
        let (mut w, leaders) = apart(3);
        let t = begin(&w, leaders[0], ReadCommitted);
        write(&mut w, &t, &[2], b"0").await;
        w.until(t.commit()).await.unwrap();
        let a = key(2, "a");
        let (t, other) = (
            begin(&w, leaders[0], ReadCommitted),
            begin(&w, leaders[0], ReadCommitted),
        );
        let ops = async {
            let v = t.view().unwrap();
            let at = t.at(2).await.unwrap();
            assert_eq!(at.insert_unique(&a, b"1").await, Ok(Insert::Exists));
            assert_eq!(
                at.insert_unique(&key(2, "b"), b"1").await,
                Ok(Insert::Inserted)
            );
            assert_eq!(at.wrote(&key(2, "b")).await, Ok(true));
            assert_eq!(at.wrote(&a).await, Ok(false));
            // Another changes the row, and moves it.
            other.view().unwrap();
            let o = other.at(2).await.unwrap();
            let c = key(2, "c");
            assert_eq!(o.insert_unique(&c, b"2").await, Ok(Insert::Inserted));
            o.write(&a, None).await.unwrap();
            o.note_move(&a, &c).await.unwrap();
            assert_eq!(other.commit().await, Ok(Ended::Committed));
            let now = at.lock_current(v, &a, LockMode::Update).await;
            assert_eq!(now, Ok(Current::Changed(c.clone().into())));
            assert_eq!(get(&at, v, &a).await, Ok(Some(b"0".to_vec())));
            let newest = at.read_latest(&c, |v| v.map(<[u8]>::to_vec)).await;
            assert_eq!(newest, Ok(Some(b"2".to_vec())));
        };
        w.until(ops).await;
    });
}

#[test]
fn a_lost_connection_fails_the_transaction_and_frees_its_locks() {
    run(async {
        let (mut w, leaders) = apart(3);
        let cut = |w: &World, n: NodeId| w.net.lock().unwrap().pipes.cut(|id| id == n);
        let gone = StoreError::Txn(TxnError::NoSuchTxn);
        assert_eq!(gone.sqlstate(), "40001");
        let t = begin(&w, leaders[0], ReadCommitted);
        write(&mut w, &t, &[1, 2], b"1").await;
        w.until(lock(&t, 2)).await.unwrap();
        cut(&w, leaders[1]);
        assert_eq!(w.until(lock(&t, 2)).await, Err(gone));
        assert_eq!(w.until(t.commit()).await, Ok(Ended::RolledBack));
        let next = begin(&w, leaders[0], ReadCommitted);
        w.until(lock(&next, 2)).await.unwrap();
        next.rollback();
        // It only read there: nothing is lost.
        let t = begin(&w, leaders[0], ReadCommitted);
        let read = async {
            let v = t.view().unwrap();
            get(&t.at(2).await.unwrap(), v, &key(2, "a")).await
        };
        assert_eq!(w.until(read).await, Ok(None));
        write(&mut w, &t, &[1], b"2").await;
        cut(&w, leaders[1]);
        assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed));
        // During the commit of the only part that wrote.
        let t = begin(&w, leaders[0], ReadCommitted);
        write(&mut w, &t, &[2], b"3").await;
        let mut commit = Box::pin(t.commit());
        assert_eq!(common::poll_pinned(commit.as_mut()), None);
        cut(&w, leaders[1]);
        let r = w.until(commit).await;
        assert_eq!(r.unwrap_err().sqlstate(), "08007");
    });
}

/// A part that comes later has the savepoints there are, neither fewer nor more.
#[test]
fn a_later_part_knows_the_savepoints() {
    run(async {
        let (mut w, leaders) = apart(3);
        let t = begin(&w, leaders[0], ReadCommitted);
        let outer = t.savepoint().unwrap();
        let inner = t.savepoint().unwrap();
        t.release(inner).unwrap();
        write(&mut w, &t, &[2], b"1").await;
        t.rollback_to(outer).unwrap();
        assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed));
        assert_eq!(seen(&mut w, leaders[0], 2).await, [None, None]);

        let t = begin(&w, leaders[0], ReadCommitted);
        t.savepoint().unwrap();
        let inner = t.savepoint().unwrap();
        t.rollback_to(inner).unwrap();
        write(&mut w, &t, &[2], b"1").await;
        t.rollback_to(inner).unwrap();
        write(&mut w, &t, &[1], b"2").await;
        assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed));
        assert_eq!(
            seen(&mut w, leaders[0], 2).await,
            [Some(b"2".to_vec()), None]
        );
    });
}

/// A wait that is given up leaves the queue at the other node: the next one gets the lock.
#[test]
fn a_wait_given_up_holds_up_nobody() {
    run(async {
        let (mut w, leaders) = apart(3);
        let [first, second, third] =
            [(); 3].map(|()| begin_with(&w, leaders[0], ReadCommitted, waits(LONG, None)));
        w.until(lock(&first, 2)).await.unwrap();
        {
            let mut waiting = std::pin::pin!(lock(&second, 2));
            assert_eq!(common::poll_pinned(waiting.as_mut()), None);
            w.run(Duration::from_millis(20));
            assert_eq!(common::poll_pinned(waiting.as_mut()), None);
        }
        w.run(Duration::from_millis(20));
        first.rollback();
        assert_eq!(w.until(lock(&third, 2)).await, Ok(()));
    });
}

/// Nobody locks the row that names the catalog's version. Whoever writes it while another commit that did
/// is in doubt waits for that one's outcome.
#[test]
fn a_commit_waits_for_one_in_doubt_that_wrote_the_same_key() {
    run(async {
        let (mut w, leaders) = apart(3);
        let all = [1u8, 2, 3].map(|_| begin(&w, leaders[0], ReadCommitted));
        for (n, t) in (0u8..).zip(&all) {
            let write = async {
                t.view().unwrap();
                t.write(&key(1, "version"), Some(&[n])).unwrap();
                // Two of them commit in two groups, the last in one.
                let at = t.at(2).await.unwrap();
                match n {
                    2 => at.read_latest(&key(2, [n]), |_| ()).await,
                    _ => at.write(&key(2, [n]), Some(&[n])).await,
                }
            };
            w.until(write).await.unwrap();
        }
        let [a, b, c] = &all;
        let ended = async { tokio::join!(a.commit(), b.commit(), c.commit()) };
        let whole = Ok(Ended::Committed);
        assert_eq!(w.until(ended).await, (whole, whole, whole));
    });
}

/// One that is to be prompt gives up before long, and nothing of it is left.
#[test]
fn a_prompt_commit_does_not_wait_for_long_for_one_in_doubt() {
    run(async {
        let mut refused = 0;
        for steps in 0..5 {
            let (mut w, leaders) = apart(3);
            let first = begin(&w, leaders[0], ReadCommitted);
            let limits = Limits {
                prompt: true,
                ..Limits::default()
            };
            let prompt = begin_with(&w, leaders[0], ReadCommitted, limits);
            let version = key(1, "version");
            first.write(&version, Some(b"1")).unwrap();
            let there = async { first.at(2).await?.write(&key(2, "x"), Some(b"1")).await };
            w.until(there).await.unwrap();
            prompt.write(&version, Some(b"2")).unwrap();
            let mut whole = std::pin::pin!(first.commit());
            for _ in 0..steps {
                assert_eq!(common::poll_pinned(whole.as_mut()), None);
                w.step();
                tokio::task::yield_now().await;
            }
            let mut commit = std::pin::pin!(prompt.commit());
            let mut ended = common::poll_pinned(commit.as_mut());
            if ended.is_none() {
                tokio::time::sleep(Duration::from_millis(150)).await;
                ended = common::poll_pinned(commit.as_mut());
            }
            // Else it was before the other, and its own record is on its way.
            if ended == Some(Err(StoreError::LockTimeout)) {
                refused += 1;
                assert_eq!(w.until(whole).await, Ok(Ended::Committed));
                let after = begin(&w, leaders[0], ReadCommitted);
                let newest = after.read_latest(&version, |v| v.map(<[u8]>::to_vec));
                assert_eq!(w.until(newest).await, Ok(Some(b"1".to_vec())));
            } else {
                assert_eq!(ended, None, "{steps}");
                let both = async { tokio::join!(whole, commit) };
                let one = Ok(Ended::Committed);
                assert_eq!(w.until(both).await, (one, one), "{steps}");
            }
        }
        assert!(refused > 0);
    });
}
