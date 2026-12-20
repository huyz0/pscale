//! Row locks: Postgres's conflict table, compatible requests ahead of
//! waiters, `NOWAIT`, `SKIP LOCKED`, and deadlock victims by timeout.

mod common;

use std::time::Duration;

use common::{H, VecLog};
use pscale_txn::Isolation::ReadCommitted;
use pscale_txn::LockMode::{KeyShare, NoKeyUpdate, Share, Update};
use pscale_txn::WaitPolicy::{Block, NoWait, SkipLocked};
use pscale_txn::{BeginOptions, Commit, RowLock, Step, TxnError};

#[test]
fn a_compatible_lock_is_granted_ahead_of_a_waiting_conflicting_one() {
    let mut h = H::hermitage();
    let holder = h.begin(ReadCommitted);
    let updater = h.begin(ReadCommitted);
    let sharer = h.begin(ReadCommitted);
    assert_eq!(
        h.lock(holder, b"1", KeyShare, Block),
        Ok(Step::Done(RowLock::Locked))
    );
    assert_eq!(h.lock(updater, b"1", Update, Block), Ok(Step::Wait(holder)));
    assert_eq!(
        h.lock(sharer, b"1", KeyShare, Block),
        Ok(Step::Done(RowLock::Locked))
    );
    assert_eq!(
        h.lock(sharer, b"2", NoKeyUpdate, Block),
        Ok(Step::Done(RowLock::Locked))
    );
    assert_eq!(
        h.lock(holder, b"2", KeyShare, Block),
        Ok(Step::Done(RowLock::Locked)),
        "KEY SHARE vs NO KEY UPDATE"
    );
    assert_eq!(
        h.lock(holder, b"2", Share, Block),
        Ok(Step::Wait(sharer)),
        "SHARE vs NO KEY UPDATE"
    );
}

#[test]
fn nowait_fails_and_skip_locked_skips() {
    let mut h = H::hermitage();
    let t1 = h.begin(ReadCommitted);
    let t2 = h.begin(ReadCommitted);
    h.lock(t1, b"1", Update, Block).unwrap();
    assert_eq!(
        h.lock(t2, b"1", Share, SkipLocked),
        Ok(Step::Done(RowLock::Skipped))
    );
    assert_eq!(
        h.lock(t2, b"2", Share, SkipLocked),
        Ok(Step::Done(RowLock::Locked))
    );
    assert_eq!(
        h.lock(t2, b"2", Share, NoWait),
        Ok(Step::Done(RowLock::Locked)),
        "own lock never conflicts"
    );
}

#[test]
fn nowait_on_a_conflicting_lock_fails_with_55p03() {
    let mut h = H::hermitage();
    let t1 = h.begin(ReadCommitted);
    let t2 = h.begin(ReadCommitted);
    h.lock(t1, b"1", Update, Block).unwrap();
    let err = h.lock(t2, b"1", KeyShare, NoWait).unwrap_err();
    assert_eq!(err, TxnError::LockNotAvailable);
    assert_eq!(err.sqlstate(), "55P03");
    assert_eq!(
        h.try_read(t2, b"1"),
        Err(TxnError::InFailedTransaction),
        "the transaction failed"
    );
    assert_eq!(
        h.e.commit(t2, &mut VecLog::default()),
        Ok(Commit::RolledBack)
    );
}

#[test]
fn deadlock_victim_is_the_waiter_whose_timeout_fires() {
    // deadlock-hard: every session waits 100 s but the last, which waits 10 ms.
    let mut h = H::hermitage();
    let mut long = BeginOptions::new(ReadCommitted);
    long.deadlock_timeout = Duration::from_secs(100);
    let mut short = long;
    short.deadlock_timeout = Duration::from_millis(10);
    let t1 = h.begin_opts(long);
    let t2 = h.begin_opts(long);
    let t3 = h.begin_opts(short);
    for (t, k) in [(t1, b"1"), (t2, b"2"), (t3, b"3")] {
        h.lock(t, k, Update, Block).unwrap();
    }
    assert_eq!(h.lock(t1, b"2", Update, Block), Ok(Step::Wait(t2)));
    assert_eq!(h.lock(t2, b"3", Update, Block), Ok(Step::Wait(t3)));
    assert_eq!(h.e.check_deadlock(t1), Ok(()), "no cycle yet");
    assert_eq!(h.lock(t3, b"1", Update, Block), Ok(Step::Wait(t1)));
    // The caller fires the shortest timer first: t3's.
    assert_eq!(h.e.deadlock_timeout(t3), Some(Duration::from_millis(10)));
    let err = h.e.check_deadlock(t3).unwrap_err();
    assert_eq!((err, err.sqlstate()), (TxnError::Deadlock, "40P01"));
    assert_eq!(h.woken(), vec![t2]);
    assert_eq!(
        h.lock(t2, b"3", Update, Block),
        Ok(Step::Done(RowLock::Locked))
    );
    assert_eq!(h.e.check_deadlock(t2), Ok(()), "not waiting");
    h.e.rollback(t3).unwrap();
}

#[test]
fn read_only_commits_at_once_and_releases_its_locks() {
    let mut h = H::hermitage();
    let t1 = h.begin(ReadCommitted);
    let t2 = h.begin(ReadCommitted);
    h.lock(t1, b"1", Update, Block).unwrap();
    assert_eq!(h.lock(t2, b"1", Update, Block), Ok(Step::Wait(t1)));
    assert!(matches!(h.try_commit(t1), Ok(Commit::Done(_))));
    assert_eq!(h.woken(), vec![t2]);
    assert_eq!(h.e.open(), 1);
}
