//! Writes of a row on another node that is locked already: nobody waits for them.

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
use pscale_store::{At, Ended, StoreError, Txn};
use pscale_txn::Isolation::{ReadCommitted, RepeatableRead, Serializable};
use pscale_txn::{LockMode, RowOp, RowOps, TxnError, View};
use spanning::{apart, begin, key};

const MODE: LockMode = LockMode::NoKeyUpdate;

/// Locks the table of group 2 for `t`, and reads row `k` there with the lock in `mode`.
async fn look(at: &At<'_>, v: View, k: &[u8], mode: Option<LockMode>) -> Option<Vec<u8>> {
    let table = key(2, "a table");
    let row = Some((v, k, mode));
    let (_, read) = at
        .lock_newest((&table, LockMode::Share), row)
        .await
        .unwrap();
    read.expect("nothing was defined meanwhile")
}

/// What an update of row `k` asks for.
fn update(k: &[u8], v: &[u8]) -> RowOps {
    let mut ops = RowOps::default();
    ops.push(RowOp::Lock(k, MODE));
    ops.push(RowOp::Put(k, v));
    ops
}

/// A new transaction puts `v` in row `k` of group 2.
async fn put(w: &mut World, node: NodeId, k: &[u8], v: &[u8]) {
    let t = begin(w, node, ReadCommitted);
    let write = async {
        t.view().unwrap();
        t.at(2).await.unwrap().write(k, Some(v)).await.unwrap();
        t.commit().await
    };
    assert_eq!(w.until(write).await, Ok(Ended::Committed));
}

/// What a new transaction sees in row `k` of group 2.
async fn seen(w: &mut World, node: NodeId, k: &[u8]) -> Option<Vec<u8>> {
    let t = begin(w, node, ReadCommitted);
    w.until(read(&t, k)).await.unwrap()
}

async fn read(t: &Txn, k: &[u8]) -> Result<Option<Vec<u8>>, StoreError> {
    let v = t.view()?;
    let at = t.at(2).await?;
    at.read(v, k, |v| v.map(<[u8]>::to_vec)).await
}

/// Runs `ops` at `v`: how many are done, and whether that took any time.
async fn writes(w: &mut World, at: &At<'_>, v: View, ops: &RowOps) -> (usize, bool) {
    let before = w.time.ms();
    let (done, r) = w.until(at.run_rows(v, ops, 0)).await;
    r.unwrap();
    (done, w.time.ms() > before)
}

#[test]
fn a_write_of_a_locked_row_is_not_waited_for() {
    run(async {
        let (mut w, leaders) = apart(3);
        let k = key(2, "k");
        put(&mut w, leaders[0], &k, b"0").await;
        let each = [(None, b"1"), (Some(1), b"2")];
        let levels = [ReadCommitted, RepeatableRead, Serializable];
        let all = levels.iter().flat_map(|level| each.map(|e| (*level, e)));
        for (level, (group, v)) in all {
            let t = begin(&w, leaders[0], level);
            let view = t.view().unwrap();
            if let Some(g) = group {
                let home = t.at(g).await.unwrap();
                w.until(home.write(&key(g, "h"), Some(v))).await.unwrap();
            }
            let at = w.until(t.at(2)).await.unwrap();
            assert!(w.until(look(&at, view, &k, Some(MODE))).await.is_some());
            assert_eq!(writes(&mut w, &at, view, &update(&k, v)).await, (2, false));
            // The next statement sees it, and the first does not.
            let old = w.until(at.read(view, &k, |r| r == Some(&v[..]))).await;
            assert!(!old.unwrap());
            assert_eq!(w.until(read(&t, &k)).await, Ok(Some(v.to_vec())));
            // One that goes with the commit.
            let view = t.view().unwrap();
            assert!(w.until(look(&at, view, &k, Some(MODE))).await.is_some());
            let last = [&v[..], b"!"].concat();
            assert_eq!(
                writes(&mut w, &at, view, &update(&k, &last)).await,
                (2, false)
            );
            assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed));
            assert_eq!(seen(&mut w, leaders[0], &k).await, Some(last));
        }
    });
}

/// The last write goes with what is said next: the question to prepare, or the commit if no other group
/// wrote.
#[test]
fn a_last_write_goes_with_the_commit() {
    run(async {
        let (mut w, leaders) = apart(3);
        let k = key(2, "k");
        put(&mut w, leaders[0], &k, b"0").await;
        let sent = |w: &World| {
            let n = w.net.lock().unwrap();
            let left = [&n.pipes.left_later, &n.pipes.served].map(|n| n.load(Relaxed));
            (n.pipes.sent.load(Relaxed), n.across, left)
        };
        // One way, and back if the other group ends the transaction itself; yes, commit and
        // acknowledged otherwise. Asked to prepare, the part leaves the pipe first.
        for (home, costs, v) in [(true, (1, 3, [2, 1]), b"1"), (false, (2, 0, [1, 0]), b"2")] {
            let t = begin(&w, leaders[0], ReadCommitted);
            if home {
                let h = t.at(1).await.unwrap();
                w.until(h.write(&key(1, "h"), Some(v))).await.unwrap();
            }
            let at = w.until(t.at(2)).await.unwrap();
            let view = t.view().unwrap();
            w.until(look(&at, view, &k, Some(MODE))).await;
            let before = sent(&w);
            assert_eq!(writes(&mut w, &at, view, &update(&k, v)).await, (2, false));
            assert_eq!(sent(&w), before);
            assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed));
            w.run(Duration::from_millis(400));
            let now = sent(&w);
            let cost = (
                now.0 - before.0,
                now.1 - before.1,
                [0, 1].map(|i| now.2[i] - before.2[i]),
            );
            assert_eq!(cost, costs);
            assert_eq!(seen(&mut w, leaders[0], &k).await, Some(v.to_vec()));
        }
        // A larger one need not be kept here.
        let t = begin(&w, leaders[0], ReadCommitted);
        let at = w.until(t.at(2)).await.unwrap();
        let view = t.view().unwrap();
        w.until(look(&at, view, &k, Some(MODE))).await;
        let before = sent(&w).0;
        let large = update(&k, &[7; 5 << 10]);
        assert_eq!(writes(&mut w, &at, view, &large).await, (2, false));
        assert_eq!(sent(&w).0, before + 1);
        // One that is not to be is not sent at all.
        let view = t.view().unwrap();
        w.until(look(&at, view, &k, Some(MODE))).await;
        assert_eq!(
            writes(&mut w, &at, view, &update(&k, b"3")).await,
            (2, false)
        );
        t.rollback();
        w.run(Duration::from_millis(20));
        assert_eq!(seen(&mut w, leaders[0], &k).await, Some(b"2".to_vec()));
    });
}

/// Every part has its own, whichever group ends the transaction.
#[test]
fn each_part_s_last_write_goes_with_its_commit() {
    run(async {
        let (mut w, leaders) = apart(3);
        let rows = [key(2, "k"), key(3, "k")];
        for (home, held, v) in [(true, 2, b"1"), (true, 1, b"2"), (false, 2, b"3")] {
            for g in [2, 3] {
                let k = rows[g as usize - 2].clone();
                let t = begin(&w, leaders[0], ReadCommitted);
                let put = async {
                    t.view().unwrap();
                    t.at(g).await.unwrap().write(&k, Some(b"0")).await.unwrap();
                    t.commit().await
                };
                assert_eq!(w.until(put).await, Ok(Ended::Committed));
            }
            let t = begin(&w, leaders[0], ReadCommitted);
            if home {
                let h = t.at(1).await.unwrap();
                w.until(h.write(&key(1, "h"), Some(v))).await.unwrap();
            }
            for (g, k) in [(2, &rows[0]), (3, &rows[1])] {
                let at = w.until(t.at(g)).await.unwrap();
                let (view, table) = (t.view().unwrap(), key(g, "a table"));
                let row = Some((view, &k[..], Some(MODE)));
                let look = at.lock_newest((&table, LockMode::Share), row);
                assert!(w.until(look).await.unwrap().1.is_some());
                if g + held > 3 {
                    assert_eq!(writes(&mut w, &at, view, &update(k, v)).await, (2, false));
                } else {
                    // One that is waited for: nothing goes with this part's question.
                    w.until(at.write(k, Some(v))).await.unwrap();
                }
            }
            let (sent, since) = (w.net.lock().unwrap().pipes.sent.load(Relaxed), w.time.ms());
            assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed));
            // Nothing had to be asked again.
            assert!(w.time.ms() - since < 400, "{}", w.time.ms() - since);
            if home {
                assert_eq!(w.net.lock().unwrap().pipes.sent.load(Relaxed), sent + held);
            }
            let t = begin(&w, leaders[0], ReadCommitted);
            for (g, k) in [(2, &rows[0]), (3, &rows[1])] {
                let at = w.until(t.at(g)).await.unwrap();
                let view = t.view().unwrap();
                let row = w.until(at.read(view, k, |v| v.map(<[u8]>::to_vec))).await;
                assert_eq!(row, Ok(Some(v.to_vec())), "{home} {held} {g}");
            }
        }
    });
}

/// What comes in one message while the part waits for a lock is done after that, all of it.
#[test]
fn a_write_and_a_read_may_come_while_the_part_waits() {
    run(async {
        let (mut w, leaders) = apart(3);
        let (k, lock) = (key(2, "k"), key(2, "lock"));
        put(&mut w, leaders[0], &k, b"0").await;
        let holder = begin(&w, leaders[0], ReadCommitted);
        let held = async {
            let at = holder.at(2).await?;
            at.lock_object(&lock, LockMode::Update).await
        };
        w.until(held).await.unwrap();
        let t = begin(&w, leaders[0], ReadCommitted);
        let at = w.until(t.at(2)).await.unwrap();
        let view = t.view().unwrap();
        w.until(look(&at, view, &k, Some(MODE))).await;
        let later = async |ms| {
            for _ in 0..ms {
                tokio::task::yield_now().await;
            }
        };
        let writes = async {
            later(50).await;
            assert_eq!(at.run_rows(view, &update(&k, b"1"), 0).await, (2, Ok(())));
            read(&t, &k).await
        };
        let ends = async {
            later(200).await;
            holder.commit().await
        };
        let all = async { tokio::join!(at.lock_object(&lock, LockMode::Update), writes, ends) };
        let (locked, row, ended) = w.until(all).await;
        assert_eq!((locked, ended), (Ok(()), Ok(Ended::Committed)));
        assert_eq!(row, Ok(Some(b"1".to_vec())));
    });
}

/// A write too large to go with the question may come after it: the part waits for it.
#[test]
fn a_question_may_overtake_a_write() {
    run(async {
        let (mut w, leaders) = apart(3);
        let k = key(2, "k");
        put(&mut w, leaders[0], &k, b"0").await;
        for n in 0..10 {
            let t = begin(&w, leaders[0], ReadCommitted);
            let h = t.at(1).await.unwrap();
            w.until(h.write(&key(1, "h"), Some(&[n]))).await.unwrap();
            let at = w.until(t.at(2)).await.unwrap();
            let view = t.view().unwrap();
            w.until(look(&at, view, &k, Some(MODE))).await;
            // From now on the pipes are slower than the links.
            w.net.lock().unwrap().pipes.slower.store(100, Relaxed);
            let large = update(&k, &[n; 5 << 10]);
            assert_eq!(writes(&mut w, &at, view, &large).await, (2, false));
            assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed));
            w.net.lock().unwrap().pipes.slower.store(0, Relaxed);
            assert_eq!(seen(&mut w, leaders[0], &k).await, Some(vec![n; 5 << 10]));
        }
    });
}

/// It is waited for if anything else could come of it.
#[test]
fn a_write_that_may_fail_is_waited_for() {
    run(async {
        let (mut w, leaders) = apart(3);
        let (k, other) = (key(2, "k"), key(2, "other"));
        put(&mut w, leaders[0], &k, b"0").await;
        put(&mut w, leaders[0], &other, b"0").await;
        let t = begin(&w, leaders[0], ReadCommitted);
        let at = w.until(t.at(2)).await.unwrap();
        // No lock was asked for, or a weaker one, or on another row.
        for (mode, locked) in [
            (None, &k),
            (Some(LockMode::Share), &k),
            (Some(MODE), &other),
        ] {
            let v = t.view().unwrap();
            assert!(w.until(look(&at, v, locked, mode)).await.is_some());
            assert_eq!(writes(&mut w, &at, v, &update(&k, b"1")).await, (2, true));
        }
        // By another statement than the one that locked it.
        let v = t.view().unwrap();
        w.until(look(&at, v, &k, Some(MODE))).await;
        let v = t.view().unwrap();
        assert_eq!(writes(&mut w, &at, v, &update(&k, b"1")).await, (2, true));
        // An insert finds whether the key is taken.
        let v = t.view().unwrap();
        w.until(look(&at, v, &k, Some(MODE))).await;
        let mut ops = update(&k, b"2");
        ops.push(RowOp::Insert(&other, b"2"));
        assert_eq!(writes(&mut w, &at, v, &ops).await, (2, true));
        // There is no row to lock.
        let v = t.view().unwrap();
        let none = key(2, "none");
        assert_eq!(w.until(look(&at, v, &none, Some(MODE))).await, None);
        assert!(writes(&mut w, &at, v, &update(&none, b"")).await.1);
        // Its new value could not be computed.
        let v = t.view().unwrap();
        w.until(look(&at, v, &k, Some(MODE))).await;
        assert_eq!(writes(&mut w, &at, v, &RowOps::default()).await, (0, false));
    });
}

/// Another transaction has the row, or had it: the look does not wait, nor lock what is not as the
/// view shows it.
#[test]
fn a_row_that_another_has_is_not_locked_ahead() {
    run(async {
        let (mut w, leaders) = apart(3);
        let k = key(2, "k");
        put(&mut w, leaders[0], &k, b"0").await;
        let holder = begin(&w, leaders[0], ReadCommitted);
        let write = async {
            let v = holder.view().unwrap();
            let at = holder.at(2).await.unwrap();
            at.run_rows(v, &update(&k, b"1"), 0).await
        };
        assert_eq!(w.until(write).await, (2, Ok(())));
        let t = begin(&w, leaders[0], ReadCommitted);
        let v = t.view().unwrap();
        let at = w.until(t.at(2)).await.unwrap();
        let row = w.until(look(&at, v, &k, Some(MODE))).await;
        assert_eq!(row.as_deref(), Some(&b"0"[..]));
        // It has to wait for the lock, alone.
        assert_eq!(writes(&mut w, &at, v, &update(&k, b"2")).await, (0, true));
        assert_eq!(w.until(holder.commit()).await, Ok(Ended::Committed));
        let row = w.until(look(&at, v, &k, Some(MODE))).await;
        assert_eq!(row.as_deref(), Some(&b"0"[..]));
        assert_eq!(writes(&mut w, &at, v, &update(&k, b"2")).await, (0, true));
        drop(t);
        assert_eq!(seen(&mut w, leaders[0], &k).await, Some(b"1".to_vec()));
    });
}

/// From REPEATABLE READ on a row that was changed since fails a statement that writes it. One that
/// has another error to say, and so writes nothing, is let say it.
#[test]
fn a_row_changed_since_the_snapshot_fails_only_its_write() {
    run(async {
        let (mut w, leaders) = apart(3);
        let k = key(2, "k");
        for level in [RepeatableRead, Serializable] {
            put(&mut w, leaders[0], &k, b"0").await;
            let t = begin(&w, leaders[0], level);
            let at = w.until(t.at(2)).await.unwrap();
            let v = t.view().unwrap();
            put(&mut w, leaders[0], &k, b"1").await;
            for _ in 0..2 {
                let row = w.until(look(&at, v, &k, Some(MODE))).await;
                assert_eq!(row.as_deref(), Some(&b"0"[..]));
            }
            let changed = StoreError::Txn(TxnError::SerializationFailure);
            let wrote = w.until(at.run_rows(v, &update(&k, b"2"), 0)).await;
            assert_eq!(wrote, (0, Err(changed)));
        }
    });
}

/// One that fails after all fails what comes next, and the commit.
#[test]
fn a_write_that_fails_after_all_is_told_of_later() {
    run(async {
        let too_large = StoreError::Txn(TxnError::WriteSetTooLarge);
        for (home, reads) in [(false, false), (true, false), (false, true), (true, true)] {
            let (mut w, leaders) = small();
            let k = key(2, "k");
            put(&mut w, leaders[0], &k, b"0").await;
            let t = begin(&w, leaders[0], ReadCommitted);
            let v = t.view().unwrap();
            if home {
                let at = t.at(1).await.unwrap();
                w.until(at.write(&key(1, "h"), Some(b"1"))).await.unwrap();
            }
            let at = w.until(t.at(2)).await.unwrap();
            w.until(look(&at, v, &k, Some(MODE))).await;
            let large = update(&k, &[7; 2_000]);
            assert_eq!(writes(&mut w, &at, v, &large).await, (2, false));
            if reads {
                assert_eq!(w.until(read(&t, &k)).await, Err(too_large));
                assert_eq!(w.until(t.commit()).await, Ok(Ended::RolledBack));
            } else {
                assert_eq!(w.until(t.commit()).await, Err(too_large), "{home}");
            }
            assert_eq!(seen(&mut w, leaders[0], &k).await, Some(b"0".to_vec()));
            assert_eq!(seen(&mut w, leaders[0], &key(1, "h")).await, None);
        }
    });
}

/// The savepoint is older than the failed write, so the transaction goes on. One set after it, which
/// the client did not know, is of no use.
#[test]
fn a_write_that_fails_after_all_is_undone_by_its_savepoint() {
    run(async {
        let (mut w, leaders) = small();
        let k = key(2, "k");
        put(&mut w, leaders[0], &k, b"0").await;
        for late in [false, true] {
            let t = begin(&w, leaders[0], ReadCommitted);
            let at = w.until(t.at(2)).await.unwrap();
            let before = t.savepoint().unwrap();
            let v = t.view().unwrap();
            w.until(look(&at, v, &k, Some(MODE))).await;
            let large = update(&k, &[7; 2_000]);
            assert_eq!(writes(&mut w, &at, v, &large).await, (2, false));
            let after = t.savepoint().unwrap();
            t.rollback_to(if late { after } else { before }).unwrap();
            let v = t.view().unwrap();
            let next = w.until(at.run_rows(v, &update(&k, b"1"), 0)).await;
            if late {
                let too_large = StoreError::Txn(TxnError::WriteSetTooLarge);
                assert_eq!(next, (0, Err(too_large)));
                continue;
            }
            assert_eq!(next, (2, Ok(())));
            assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed));
            assert_eq!(seen(&mut w, leaders[0], &k).await, Some(b"1".to_vec()));
        }
    });
}

/// A deleted row, and one that a savepoint brings back.
#[test]
fn a_row_is_deleted_without_waiting() {
    run(async {
        let (mut w, leaders) = apart(3);
        let k = key(2, "k");
        put(&mut w, leaders[0], &k, b"0").await;
        for back in [true, false] {
            let t = begin(&w, leaders[0], ReadCommitted);
            let at = w.until(t.at(2)).await.unwrap();
            let before = t.savepoint().unwrap();
            let v = t.view().unwrap();
            w.until(look(&at, v, &k, Some(LockMode::Update))).await;
            let mut ops = RowOps::default();
            ops.push(RowOp::Lock(&k, LockMode::Update));
            ops.push(RowOp::Delete(&k));
            assert_eq!(writes(&mut w, &at, v, &ops).await, (2, false));
            if back {
                t.rollback_to(before).unwrap();
            }
            assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed));
            let left = back.then(|| b"0".to_vec());
            assert_eq!(seen(&mut w, leaders[0], &k).await, left);
        }
    });
}

/// Nodes that take a kilobyte of a transaction's writes.
fn small() -> (World, Vec<NodeId>) {
    for seed in 0..200 {
        let mut w = World::new(seed, 3, 2);
        w.settings.txn.max_write_bytes = 1_000;
        let (w, leaders) = spanning::begun(w);
        if leaders[0] != leaders[1] {
            return (w, leaders);
        }
    }
    panic!("no such seed");
}
