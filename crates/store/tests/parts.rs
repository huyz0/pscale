//! Transactions with parts in groups that other nodes lead.

#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod cluster;
mod common;
mod spanning;

use std::ops::Bound::{Excluded, Included};
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use cluster::World;
use common::run;
use pscale_raft::NodeId;
use pscale_store::{At, Chunk, Ended, Limits, PART_KEYS, StoreError, Txn};
use pscale_txlog::GroupId;
use pscale_txn::Isolation::{ReadCommitted, RepeatableRead, Serializable};
use pscale_txn::{Current, Insert, LockMode, TxnError, View};
use spanning::{apart, begin, begin_with, begun, key};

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

#[test]
fn a_serializable_transaction_stays_in_its_group() {
    run(async {
        let (mut w, leaders) = apart(3);
        let t = begin(&w, leaders[0], Serializable);
        write(&mut w, &t, &[1], b"1").await;
        let e = t.at(2).await.err();
        assert_eq!(e, Some(TxnError::SerializableAcrossGroups.into()));
        // That failed the statement, as any error does.
        assert_eq!(w.until(t.commit()).await, Ok(Ended::RolledBack));
        assert_eq!(t.at(2).await.err(), Some(TxnError::NoSuchTxn.into()));
    });
}

const LONG: Duration = Duration::from_secs(20);

fn waits(deadlock: Duration, lock: Option<Duration>) -> Limits {
    Limits {
        deadlock,
        lock,
        session: None,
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
fn a_scan_of_another_nodes_rows_comes_in_chunks() {
    run(async {
        let (mut w, leaders) = apart(3);
        const N: usize = 3_000;
        let k = |i: usize| key(2, format!("{i:05}"));
        let t = begin(&w, leaders[0], ReadCommitted);
        let fill = async {
            t.view().unwrap();
            let at = t.at(2).await.unwrap();
            for i in 0..N {
                at.write(&k(i), Some(&[i as u8; 100])).await.unwrap();
            }
        };
        w.until(fill).await;
        assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed));
        let t = begin(&w, leaders[0], ReadCommitted);
        for latest in [false, true] {
            let scan = async {
                let v = t.view().unwrap();
                let at = t.at(2).await.unwrap();
                let mut c = Chunk::new();
                let (from, to) = (k(1), k(N - 1));
                let (from, to) = (Included(&from[..]), Excluded(&to[..]));
                let mut rows = 1;
                loop {
                    let r = match latest {
                        false => at.scan(v, from, to, &mut c).await,
                        true => at.scan_latest(from, to, &mut c).await,
                    };
                    r.unwrap();
                    assert!(c.len() <= 1_024);
                    for i in 0..c.len() {
                        assert_eq!(c.row(i), (&k(rows)[..], &[rows as u8; 100][..]));
                        rows += 1;
                    }
                    if !c.more() {
                        break;
                    }
                    if rows > N / 2 {
                        // A portal that rests, and one that goes elsewhere in between.
                        c.rest();
                    } else {
                        c.pause();
                    }
                    get(&at, v, &k(5)).await.unwrap();
                }
                assert_eq!(rows, N - 1);
                // There is no more to get.
                at.scan(v, from, to, &mut c).await.unwrap();
                assert!(c.is_empty());
            };
            w.until(scan).await;
        }
    });
}

/// Rows sent to the session's node keep no page of the cache where they were read, nor does the
/// scan of those that follow, which goes on all the same.
#[test]
fn a_scan_served_to_another_node_holds_no_page_between_its_chunks() {
    run(async {
        let (mut w, leaders) = (0..200)
            .map(|seed| {
                let mut w = World::new(seed, 3, 2);
                w.settings = cell::small();
                w.cell = Some(cell::Cell::default());
                begun(w)
            })
            .find(|(_, leaders)| leaders[0] != leaders[1])
            .expect("a seed");
        const N: usize = 3_000;
        let k = |i: usize| key(2, format!("{i:05}"));
        let t = begin(&w, leaders[0], ReadCommitted);
        let fill = async {
            t.view().unwrap();
            let at = t.at(2).await.unwrap();
            for i in 0..N {
                at.write(&k(i), Some(&[i as u8; 100])).await.unwrap();
            }
        };
        w.until(fill).await;
        assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed));
        let there = w.store(leaders[1], 2);
        for _ in 0..3 {
            w.run(Duration::from_secs(61));
            w.until(there.maintain()).await.unwrap();
        }
        let t = begin(&w, leaders[0], ReadCommitted);
        let caches = w.cell.as_ref().unwrap().caches.clone();
        let mut unlinked = 0;
        let scan = async {
            let v = t.view().unwrap();
            let mut c = Chunk::new();
            let (from, to) = (k(0), k(N));
            let (from, to) = (Included(&from[..]), Excluded(&to[..]));
            let at = t.at(2).await.unwrap();
            let mut seen = 0;
            loop {
                at.scan(v, from, to, &mut c).await.unwrap();
                assert!((0..c.len()).all(|i| c.row(i).1 == [(seen + i) as u8; 100]));
                seen += c.len();
                // The next chunk, asked for ahead, is read there.
                tokio::time::sleep(Duration::from_millis(1)).await;
                let revoked: Vec<_> = caches.iter().map(|c| c.revoke(spanning::DB)).collect();
                unlinked += revoked.iter().map(|r| r.unlinked_entries).sum::<u64>();
                assert!(revoked.iter().all(|r| r.pinned == 0), "{revoked:?}");
                if !c.more() {
                    break;
                }
            }
            assert_eq!(seen, N);
        };
        w.until(scan).await;
        assert!(unlinked > 0);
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

/// A scan is cut for several threads where the transaction's own group has the rows. Those of
/// another are read by one.
#[test]
fn a_scan_is_cut_in_its_own_group_only() {
    run(async {
        let (mut w, leaders) = apart(3);
        let t = begin(&w, leaders[0], ReadCommitted);
        // A row of the other group is a round trip.
        let rows = [(1, 3 * PART_KEYS as u32), (2, 50)];
        let writes = async {
            t.view().unwrap();
            for (g, n) in rows {
                let at = t.at(g).await.unwrap();
                for i in 0..n {
                    let k = key(g, i.to_be_bytes());
                    at.write(&k, Some(b"v")).await.unwrap();
                }
            }
        };
        w.until(writes).await;
        assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed));
        // Each group files its rows after that.
        w.run(Duration::from_millis(400));
        let t = begin(&w, leaders[0], ReadCommitted);
        let cuts = async {
            t.view().unwrap();
            let mut all = Vec::new();
            for (g, _) in rows {
                let (lo, hi) = (key(g, ""), key(g + 1, ""));
                let at = t.at(g).await.unwrap();
                all.push(at.cuts(Included(&lo), Excluded(&hi)).await.len());
            }
            all
        };
        let cuts = w.until(cuts).await;
        assert!((2..=3).contains(&cuts[0]) && cuts[1] == 0, "{cuts:?}");
    });
}
