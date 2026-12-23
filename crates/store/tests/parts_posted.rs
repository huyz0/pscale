//! Writes of a row on another node that is locked already: nobody waits for them.

#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod cluster;
mod common;
mod spanning;

use cluster::World;
use common::run;
use pscale_raft::NodeId;
use pscale_store::{At, Ended, StoreError, Txn};
use pscale_txn::Isolation::ReadCommitted;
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
        for (group, v) in [(None, b"1"), (Some(1), b"2")] {
            let t = begin(&w, leaders[0], ReadCommitted);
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
            // One that the commit may overtake.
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
