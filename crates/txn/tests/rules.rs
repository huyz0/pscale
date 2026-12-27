//! The engine's rules beyond Hermitage: waits on locked and committing rows,
//! lock modes, deadlocks, savepoints, limits and the transaction lifecycle.

mod common;

use std::ops::{Bound, ControlFlow};

use common::{H, LEVELS, VecLog};
use pscale_clock::Timestamp;
use pscale_txn::Isolation::{ReadCommitted, RepeatableRead, Serializable};
use pscale_txn::LockMode::{Share, Update};
use pscale_txn::WaitPolicy::Block;
use pscale_txn::{BeginOptions, Commit, Engine, Memory, RowLock, Settings, Step, TxnError};

fn s(v: &str) -> Option<String> {
    Some(v.to_string())
}

#[test]
fn a_lock_only_holder_lets_the_waiter_proceed_at_every_level() {
    for iso in LEVELS {
        let mut h = H::hermitage();
        let t1 = h.begin(iso);
        let t2 = h.begin(iso);
        assert_eq!(
            h.lock(t1, b"1", Update, Block),
            Ok(Step::Done(RowLock::Locked))
        );
        assert_eq!(h.try_write(t2, b"1", Some(b"12")), Ok(Step::Wait(t1)));
        h.commit(t1);
        assert_eq!(h.woken(), vec![t2]);
        assert_eq!(
            h.try_write(t2, b"1", Some(b"12")),
            Ok(Step::Done(())),
            "{iso:?}"
        );
        h.commit(t2);
    }
}

#[test]
fn an_aborted_holder_lets_the_waiter_proceed_at_every_level() {
    for iso in LEVELS {
        let mut h = H::hermitage();
        let t1 = h.begin(iso);
        let t2 = h.begin(iso);
        h.write(t1, b"1", b"11");
        assert_eq!(h.lock(t2, b"1", Share, Block), Ok(Step::Wait(t1)));
        h.e.rollback(t1).unwrap();
        assert_eq!(h.woken(), vec![t2]);
        assert_eq!(
            h.lock(t2, b"1", Share, Block),
            Ok(Step::Done(RowLock::Locked)),
            "{iso:?}"
        );
        h.commit(t2);
    }
}

#[test]
fn read_committed_skips_a_row_deleted_while_it_waited() {
    let mut h = H::hermitage();
    let t1 = h.begin(ReadCommitted);
    let t2 = h.begin(ReadCommitted);
    assert_eq!(h.try_write(t1, b"1", None), Ok(Step::Done(())));
    assert_eq!(h.lock(t2, b"1", Update, Block), Ok(Step::Wait(t1)));
    h.commit(t1);
    assert_eq!(
        h.lock(t2, b"1", Update, Block),
        Ok(Step::Done(RowLock::Deleted))
    );
    // a blind write after the delete is an insert, and proceeds
    assert_eq!(h.try_write(t2, b"1", Some(b"new")), Ok(Step::Done(())));
    h.commit(t2);
}

#[test]
fn a_row_lock_on_a_row_changed_after_the_snapshot_fails_without_waiting() {
    for iso in [RepeatableRead, Serializable] {
        let mut h = H::hermitage();
        let t1 = h.begin(iso);
        assert_eq!(h.read(t1, b"1"), s("10"));
        let t2 = h.begin(iso);
        h.write(t2, b"1", b"11");
        h.commit(t2);
        assert_eq!(
            h.lock(t1, b"1", Share, Block),
            Err(TxnError::SerializationFailure),
            "{iso:?}"
        );
    }
}

#[test]
fn rollback_to_savepoint_drops_later_writes_and_locks() {
    let mut h = H::hermitage();
    let t1 = h.begin(ReadCommitted);
    let t2 = h.begin(ReadCommitted);
    h.write(t1, b"1", b"11");
    let sp = h.e.savepoint(t1).unwrap();
    h.write(t1, b"1", b"111");
    h.write(t1, b"2", b"22");
    let inner = h.e.savepoint(t1).unwrap();
    h.write(t1, b"3", b"33");
    assert_eq!(h.try_write(t2, b"2", Some(b"x")), Ok(Step::Wait(t1)));
    h.e.rollback_to(t1, sp).unwrap();
    assert_eq!(
        h.woken(),
        vec![t2],
        "the lock on 2 was taken after the savepoint"
    );
    assert_eq!(
        h.e.rollback_to(t1, inner),
        Err(TxnError::NoSuchSavepoint),
        "the inner savepoint is gone"
    );
    assert_eq!(h.read(t1, b"1"), s("11"));
    assert_eq!(h.read(t1, b"2"), s("20"));
    assert_eq!(h.read(t1, b"3"), None);
    assert_eq!(h.try_write(t2, b"2", Some(b"x")), Ok(Step::Done(())));
    assert_eq!(
        h.try_write(t2, b"1", Some(b"x")),
        Ok(Step::Wait(t1)),
        "the lock on 1 predates the savepoint"
    );
    let again = h.e.savepoint(t1).unwrap();
    h.e.release(t1, again).unwrap();
    assert_eq!(h.e.release(t1, again), Err(TxnError::NoSuchSavepoint));
    h.commit(t1);
    let t3 = h.begin(ReadCommitted);
    assert_eq!(h.read(t3, b"1"), s("11"));
}

#[test]
fn a_reader_waits_for_a_committing_write_at_or_below_its_snapshot() {
    let mut h = H::hermitage();
    let early = h.begin(RepeatableRead);
    assert_eq!(h.read(early, b"1"), s("10"));
    let t1 = h.begin(ReadCommitted);
    h.write(t1, b"1", b"11");
    let mut log = VecLog::default();
    let Ok(Commit::Pending(cts)) = h.e.commit(t1, &mut log) else {
        panic!("pending")
    };
    assert_eq!(log.0.len(), 1);
    assert_eq!(log.0[0].commit_ts, cts);
    let late = h.begin(ReadCommitted);
    assert_eq!(h.try_read(late, b"1").unwrap(), Step::Wait(t1));
    let mut rows = 0;
    let step = h.e.scan(late, Bound::Unbounded, Bound::Unbounded, |_, _| {
        rows += 1;
        ControlFlow::Continue(())
    });
    assert_eq!(step, Ok(Step::Wait(t1)));
    assert_eq!(rows, 0);
    assert_eq!(
        h.read(early, b"1"),
        s("10"),
        "a snapshot before the commit does not wait"
    );
    h.e.on_durable(t1);
    assert_eq!(h.woken(), vec![late]);
    assert_eq!(h.read(late, b"1"), s("11"));
    assert_eq!(
        h.e.commit(t1, &mut log),
        Err(TxnError::NoSuchTxn),
        "already committed"
    );
}

#[test]
fn rollback_to_after_an_error_keeps_what_came_before_the_savepoint() {
    let mut h = H::hermitage();
    let t1 = h.begin(RepeatableRead);
    let t2 = h.begin(ReadCommitted);
    h.write(t1, b"1", b"11");
    let sp = h.e.savepoint(t1).unwrap();
    h.write(t1, b"3", b"33");
    h.lock(t2, b"2", Update, Block).unwrap();
    assert_eq!(
        h.lock(t1, b"2", Update, pscale_txn::WaitPolicy::NoWait),
        Err(TxnError::LockNotAvailable)
    );
    assert_eq!(h.try_read(t1, b"1"), Err(TxnError::InFailedTransaction));
    assert_eq!(
        h.e.release(t1, sp),
        Err(TxnError::InFailedTransaction),
        "only a rollback is accepted"
    );
    let t4 = h.begin(ReadCommitted);
    assert_eq!(h.read(t4, b"3"), None, "its write is no longer pending");
    assert_eq!(
        h.try_write(t4, b"3", Some(b"y")),
        Ok(Step::Done(())),
        "the error aborted the subtransaction, so its lock is gone already"
    );
    h.e.rollback(t4).unwrap();
    assert_eq!(
        h.try_write(t2, b"1", Some(b"x")),
        Ok(Step::Wait(t1)),
        "the failed transaction still holds the lock it took before the savepoint"
    );
    h.e.rollback_to(t1, sp).unwrap();
    assert_eq!(
        h.read(t1, b"1"),
        s("11"),
        "the write before the savepoint stays"
    );
    assert_eq!(h.read(t1, b"3"), None, "the write after it is gone");
    assert_eq!(
        h.try_write(t2, b"1", Some(b"x")),
        Ok(Step::Wait(t1)),
        "the lock before the savepoint stays"
    );
    h.commit(t1);
    assert_eq!(h.woken(), vec![t2]);
    let t3 = h.begin(ReadCommitted);
    assert_eq!(h.read(t3, b"1"), s("11"));
}

#[test]
fn a_doomed_transaction_stays_doomed_after_rollback_to() {
    let mut h = H::hermitage();
    let t1 = h.begin(Serializable);
    let t2 = h.begin(Serializable);
    h.read(t1, b"1");
    h.read(t2, b"2");
    let sp = h.e.savepoint(t2).unwrap();
    h.write(t1, b"2", b"21");
    h.write(t2, b"1", b"11");
    h.commit(t1);
    assert_eq!(h.try_read(t2, b"2"), Err(TxnError::SerializationFailure));
    h.e.rollback_to(t2, sp).unwrap();
    assert_eq!(h.try_read(t2, b"2"), Err(TxnError::SerializationFailure));
}

#[test]
fn a_serializable_scan_conflicts_with_a_writer_that_committed_in_its_range() {
    // T1 takes a snapshot; T2 reads b, inserts 3 and commits; T1 scans (missing 3)
    // and writes b. T1 -> T2 -> T1 with T2 first: T1 fails, as in Postgres.
    let mut h = H::hermitage();
    h.setup(&[(b"b", b"0")]);
    let t1 = h.begin(Serializable);
    assert_eq!(h.read(t1, b"9"), None);
    let t2 = h.begin(Serializable);
    assert_eq!(h.read(t2, b"b"), s("0"));
    h.write(t2, b"3", b"30");
    h.commit(t2);
    let rows = h.scan(t1).unwrap().done().unwrap();
    assert!(!rows.iter().any(|(k, _)| k == "3"));
    assert_eq!(
        h.try_write(t1, b"b", Some(b"1")),
        Err(TxnError::SerializationFailure)
    );
}

#[test]
fn a_serializable_scan_conflicts_with_a_pending_writer_in_its_range() {
    let mut h = H::hermitage();
    h.setup(&[(b"b", b"0")]);
    let t1 = h.begin(Serializable);
    let t2 = h.begin(Serializable);
    assert_eq!(h.read(t2, b"b"), s("0"));
    h.write(t2, b"3", b"30");
    let rows = h.scan(t1).unwrap().done().unwrap();
    assert!(!rows.iter().any(|(k, _)| k == "3"));
    h.write(t1, b"b", b"1");
    h.commit(t2);
    assert_eq!(h.try_commit(t1), Err(TxnError::SerializationFailure));
}

#[test]
fn scans_merge_own_writes_and_stop_where_the_visitor_breaks() {
    let mut h = H::hermitage();
    h.setup(&[(b"3", b"30"), (b"4", b"40")]);
    let t = h.begin(Serializable);
    h.write(t, b"0", b"0");
    h.write(t, b"2", b"22");
    assert_eq!(h.try_write(t, b"3", None), Ok(Step::Done(())));
    h.write(t, b"5", b"50");
    let mut seen = Vec::new();
    h.e.scan(t, Bound::Unbounded, Bound::Unbounded, |k, v| {
        seen.push((k.to_vec(), v.to_vec()));
        if k == b"4" {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    })
    .unwrap();
    let keys: Vec<&[u8]> = seen.iter().map(|(k, _)| &k[..]).collect();
    assert_eq!(keys, vec![&b"0"[..], b"1", b"2", b"4"]);
    assert_eq!(seen[2].1, b"22");
    // A writer past where the scan stopped does not conflict with it.
    let w = h.begin(Serializable);
    h.write(w, b"9", b"90");
    h.commit(w);
    h.commit(t);
    let empty = h.begin(ReadCommitted);
    let step = h.e.scan(
        empty,
        Bound::Included(&b"9"[..]),
        Bound::Excluded(&b"1"[..]),
        |_, _| ControlFlow::Continue(()),
    );
    assert_eq!(step, Ok(Step::Done(Memory::Has(()))));
}

#[test]
fn serializable_scan_conflicts_with_a_later_insert_in_its_range() {
    let mut h = H::hermitage();
    let r = h.begin(Serializable);
    let w = h.begin(Serializable);
    let other = h.begin(Serializable);
    // r scans the table and writes key 5; w inserts into the range and reads 5.
    h.scan(r).unwrap();
    h.write(w, b"3", b"30");
    assert_eq!(h.read(w, b"5"), None);
    h.write(r, b"5", b"50");
    h.commit(w);
    assert_eq!(h.try_commit(r), Err(TxnError::SerializationFailure));
    h.commit(other);
    assert_eq!(h.e.ssi_tracked(), 0, "nothing overlaps any more");
    assert_eq!(h.e.siread_bytes(), 0);
}

#[test]
fn serializable_reads_see_conflicts_with_pending_and_committed_writers() {
    // r reads a key w has written but not committed, and a key c committed after r's snapshot.
    let mut h = H::hermitage();
    let r = h.begin(Serializable);
    assert_eq!(h.read(r, b"2"), s("20"));
    let w = h.begin(Serializable);
    let c = h.begin(Serializable);
    h.write(c, b"2", b"21");
    h.write(c, b"9", b"9");
    h.commit(c);
    h.write(w, b"1", b"11");
    assert_eq!(h.read(r, b"1"), s("10"));
    assert_eq!(h.read(r, b"2"), s("20"));
    let mut rows = 0;
    h.e.scan(r, Bound::Unbounded, Bound::Unbounded, |_, _| {
        rows += 1;
        ControlFlow::Continue(())
    })
    .unwrap();
    assert_eq!(rows, 2);
    // r -> w and r -> c, with c committed. When r writes a key t1 has read,
    // t1 -> r -> c is dangerous with c first, so r, the pivot, fails at once.
    let t1 = h.begin(Serializable);
    assert_eq!(h.read(t1, b"7"), None);
    assert_eq!(
        h.try_write(r, b"7", Some(b"70")),
        Err(TxnError::SerializationFailure)
    );
    h.commit(w);
    h.commit(t1);
}

#[test]
fn a_doomed_transaction_fails_at_its_next_operation() {
    let mut h = H::hermitage();
    let t1 = h.begin(Serializable);
    let t2 = h.begin(Serializable);
    h.read(t1, b"1");
    h.read(t2, b"2");
    h.write(t1, b"2", b"21");
    h.write(t2, b"1", b"11");
    h.commit(t1);
    assert_eq!(h.try_read(t2, b"1"), Err(TxnError::SerializationFailure));
    assert_eq!(h.e.rollback(t2), Ok(()));
}

#[test]
fn lifecycle_errors() {
    let mut h = H::hermitage();
    assert_eq!(h.e.statement(99), Err(TxnError::NoSuchTxn));
    assert_eq!(h.e.rollback(99), Err(TxnError::NoSuchTxn));
    assert_eq!(h.e.read_latest(99).unwrap_err(), TxnError::NoSuchTxn);
    assert_eq!(h.e.rollback_to(99, 0), Err(TxnError::NoSuchTxn));
    let t = h.begin(ReadCommitted);
    assert_eq!(h.e.rollback_to(t, 7), Err(TxnError::NoSuchSavepoint));
    assert_eq!(h.e.release(t, 7), Err(TxnError::NoSuchSavepoint));
    let mut opts = BeginOptions::new(ReadCommitted);
    opts.read_only = true;
    let ro = h.begin_opts(opts);
    let err = h.try_write(ro, b"1", Some(b"x")).unwrap_err();
    assert_eq!(
        (err, err.sqlstate()),
        (TxnError::ReadOnlyTransaction, "25006")
    );
    assert!(err.to_string().contains("read-only"));
    assert_eq!(h.try_commit(ro), Ok(Commit::RolledBack));
    let mut log = VecLog::default();
    h.write(t, b"1", b"11");
    let Ok(Commit::Pending(_)) = h.e.commit(t, &mut log) else {
        panic!()
    };
    assert_eq!(h.e.rollback(t), Err(TxnError::NoSuchTxn), "committing");
    assert_eq!(h.e.rollback_to(t, 0), Err(TxnError::NoSuchTxn));
    assert_eq!(h.try_read(t, b"1"), Err(TxnError::NoSuchTxn));
    h.e.on_durable(t);
    h.e.on_durable(t);
    let a = h.begin(ReadCommitted);
    h.e.on_durable(a);
    assert_eq!(
        h.e.open(),
        1,
        "on_durable of an active transaction changes nothing"
    );
    let codes: Vec<&str> = [
        TxnError::SerializationFailure,
        TxnError::Deadlock,
        TxnError::LockNotAvailable,
        TxnError::WriteSetTooLarge,
        TxnError::OutOfPredicateLocks,
        TxnError::LogBackpressure,
        TxnError::ReadOnlyTransaction,
        TxnError::InFailedTransaction,
        TxnError::NoSuchTxn,
        TxnError::NoSuchSavepoint,
    ]
    .iter()
    .map(|e| {
        assert!(e.to_string().ends_with(&format!("({})", e.sqlstate())));
        e.sqlstate()
    })
    .collect();
    assert_eq!(
        codes,
        [
            "40001", "40P01", "55P03", "54000", "53200", "53000", "25006", "25P02", "25P01",
            "3B001"
        ]
    );
}

#[test]
fn a_new_leader_replays_the_log_and_commits_above_it() {
    let mut h = H::hermitage();
    let t = h.begin(ReadCommitted);
    h.write(t, b"1", b"11");
    h.commit(t);
    let records = h.log.records.clone();
    let mut e = Engine::new(Settings::default(), Timestamp::ZERO);
    for r in &records {
        e.replay(r).unwrap();
        e.replay(r).unwrap();
    }
    let last = records.last().unwrap().commit_ts;
    assert_eq!(
        e.memory().get(b"1", Timestamp::MAX).unwrap().value,
        Some(&b"11"[..])
    );
    let t = e.begin(BeginOptions::new(ReadCommitted));
    e.write(t, b"1", Some(b"12"), true).unwrap();
    let Ok(Commit::Pending(cts)) = e.commit(t, &mut VecLog::default()) else {
        panic!()
    };
    assert!(cts > last, "the clock starts above the replayed log");
    let mut stale = records[0].clone();
    stale.commit_ts = Timestamp::from_u64(1);
    assert!(
        e.replay(&stale).is_err(),
        "an out-of-order record is refused"
    );
}

/// Who scans over what one on its way to the log wrote, and does not see it, came before that one: it may
/// not write what that one read.
#[test]
fn a_scan_beside_a_commit_on_its_way_comes_before_it() {
    // The new row is in the range that is read, or before it, or behind it.
    for (row, passes) in [(b"15", false), (b"05", true), (b"19", true)] {
        let mut h = H::hermitage();
        let (r, w) = (h.begin(Serializable), h.begin(Serializable));
        assert_eq!(h.read(r, b"1").as_deref(), Some("10"));
        assert_eq!(h.read(w, b"2").as_deref(), Some("20"));
        h.write(w, row, b"new");
        assert!(matches!(h.e.commit(w, &mut h.log), Ok(Commit::Pending(_))));
        let mut seen = 0;
        let done =
            h.e.scan(r, Bound::Included(b"10"), Bound::Excluded(b"18"), |_, _| {
                seen += 1;
                ControlFlow::Continue(())
            });
        assert!(matches!(done, Ok(Step::Done(_))) && seen == 0);
        let wrote = h.try_write(r, b"2", Some(b"r"));
        h.e.on_durable(w);
        let ended = wrote.and_then(|_| h.try_commit(r).map(|_| ()));
        assert_eq!(ended.is_ok(), passes, "{row:?}: {ended:?}");
    }
}
