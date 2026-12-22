//! AC-14: what Postgres 17 tests of prepared transactions, as far as it applies to one group.
//! Each test names the part of `src/test/regress/sql/prepared_xacts.sql` or
//! `src/test/recovery/t/009_twophase.pl` it follows; the answers are those files' own.
//!
//! Left out: names given by a user (a branch is named by its leader), advisory locks (the session's),
//! `SERIALIZABLE` (AC-12), a cursor open across the `PREPARE` (a statement keeps its view, the
//! gateway its cursor), restarts from a checkpoint's two-phase files (there are none: the log keeps
//! the prepare, AC-5), a session that connects again and `pg_subtrans` after a restart (the engine
//! has neither), and what a hot standby shows. One thing differs, and is decided so
//! (OQ-65): a reader above a prepare waits for its outcome, and does not read past it.

mod bench;

use bench::*;
use pscale_txn::{
    LockMode, Outcome, Prepare, RowLock, Standing, Step, TxnError, TxnId, WaitPolicy,
};

fn has(v: &[u8]) -> Step<Option<Vec<u8>>> {
    Step::Done(Some(v.to_vec()))
}

/// "Test ROLLBACK PREPARED" and "Test COMMIT PREPARED".
#[test]
fn others_see_a_prepared_row_once_it_is_committed_and_never_if_not() {
    let mut b = Bench::new();
    b.put(b"foobar", b"aaa");
    let t = b.begin(RC);
    b.write(t, b"foobar", Some(b"bbb"));
    assert_eq!(b.read(t, b"foobar"), has(b"bbb"), "its own");
    let old = b.begin(RR);
    assert_eq!(b.read(old, b"foobar"), has(b"aaa"));
    b.prepare(t, 9);
    assert_eq!(b.read(old, b"foobar"), has(b"aaa"));
    b.e.resolve(outcome(t, 9, None), 10).unwrap();
    let r = b.begin(RC);
    assert_eq!(b.read(r, b"foobar"), has(b"aaa"));

    let t = b.begin(RC);
    b.write(t, b"new", Some(b"ddd"));
    let p = b.prepare(t, 11);
    b.e.resolve(outcome(t, 11, Some(p.ts)), 12).unwrap();
    let r = b.begin(RC);
    assert_eq!(b.read(r, b"foobar"), has(b"aaa"));
    assert_eq!(b.read(r, b"new"), has(b"ddd"));
    // One whose snapshot is older sees neither.
    assert_eq!(b.read(old, b"new"), Step::Done(None));
}

/// "Test subtransactions": what was rolled back to a savepoint is not prepared, the rest is.
#[test]
fn a_prepare_has_what_its_savepoints_left() {
    let mut b = Bench::new();
    let t = b.begin(RC);
    b.write(t, b"px1", Some(b"1"));
    let sp = b.e.savepoint(t).unwrap();
    b.write(t, b"px2", Some(b"2"));
    b.e.rollback_to(t, sp).unwrap();
    b.e.savepoint(t).unwrap();
    b.write(t, b"px3", Some(b"3"));
    let p = b.prepare(t, 9);
    // The row that was given up is anyone's.
    let u = b.begin(RC);
    b.write(u, b"px2", Some(b"9"));
    b.e.rollback(u).unwrap();
    b.e.resolve(outcome(t, 9, Some(p.ts)), 10).unwrap();
    let r = b.begin(RC);
    let rows = [b"px1", b"px2", b"px3"].map(|k| b.read(r, k));
    assert_eq!(rows, [has(b"1"), Step::Done(None), has(b"3")]);
}

/// "pxtest3 should be locked because of the pending DROP", and gone once that is committed.
#[test]
fn a_prepared_drop_keeps_its_table_from_others() {
    let mut b = Bench::new();
    b.put(b"catalog", b"pxtest3");
    let t = b.begin(RC);
    let table = |b: &mut Bench, t, mode| b.e.lock_object(t, b"pxtest3", mode);
    assert_eq!(table(&mut b, t, LockMode::Update), Ok(Step::Done(())));
    b.write(t, b"catalog", None);
    let p = b.prepare(t, 9);
    let u = b.begin(RC);
    assert_eq!(table(&mut b, u, LockMode::KeyShare), Ok(Step::Wait(t)));
    b.e.rollback(u).unwrap();
    b.e.resolve(outcome(t, 9, Some(p.ts)), 10).unwrap();
    let u = b.begin(RC);
    assert_eq!(table(&mut b, u, LockMode::KeyShare), Ok(Step::Done(())));
    assert_eq!(b.read(u, b"catalog"), Step::Done(None));
}

/// "Test row-level locks held by prepared transactions", by one and by two at once.
#[test]
fn a_row_that_prepared_ones_share_is_nobody_s_to_update() {
    let mut b = Bench::new();
    let share = |b: &mut Bench, at| {
        let t = b.begin(RC);
        let l = b.lock(t, b"a", LockMode::Share);
        assert_eq!(l, Ok(Step::Done(RowLock::Locked)));
        b.prepare(t, at);
        t
    };
    let update = |b: &mut Bench| {
        let u = b.begin(RC);
        let l = b.e.lock_row(u, b"a", LockMode::Update, WaitPolicy::NoWait);
        b.e.rollback(u).unwrap();
        l
    };
    let p1 = share(&mut b, 9);
    assert_eq!(update(&mut b), Err(TxnError::LockNotAvailable));
    let p2 = share(&mut b, 10);
    assert_eq!(update(&mut b), Err(TxnError::LockNotAvailable));
    b.e.resolve(outcome(p1, 9, None), 11).unwrap();
    assert_eq!(update(&mut b), Err(TxnError::LockNotAvailable));
    b.e.resolve(outcome(p2, 10, None), 12).unwrap();
    assert_eq!(update(&mut b), Ok(Step::Done(RowLock::Locked)));
}

/// What the log of 009_twophase.pl's primary holds of its prepared transactions.
enum Record {
    Prepared(Prepare),
    Ended(Outcome),
}

/// The engine of a node that starts again, or takes over: it has the log and nothing else.
fn restart(log: &[Record]) -> Bench {
    let mut b = Bench::new();
    for (at, r) in (9..).zip(log) {
        match r {
            Record::Prepared(p) => b.e.replay_prepare(p.clone(), at),
            Record::Ended(o) => b.e.resolve(o.clone(), at).unwrap(),
        }
    }
    b
}

/// `INSERT`, `SAVEPOINT s1`, `INSERT`, `PREPARE TRANSACTION`, as each of its transactions does.
fn two_rows(b: &mut Bench, log: &mut Vec<Record>, first: u8) -> TxnId {
    let t = b.begin(RC);
    b.write(t, &[first], Some(b"issued"));
    b.e.savepoint(t).unwrap();
    b.write(t, &[first + 1], Some(b"issued"));
    let p = b.prepare(t, 9 + log.len() as u64);
    log.push(Record::Prepared(p));
    t
}

/// `COMMIT PREPARED` and `ROLLBACK PREPARED`.
fn end(b: &mut Bench, log: &mut Vec<Record>, t: TxnId, commits: bool) {
    let at = |r: &Record| matches!(r, Record::Prepared(p) if p.branch == branch(t));
    let i = log.iter().rposition(at).expect("prepared");
    let Record::Prepared(p) = &log[i] else {
        unreachable!()
    };
    let o = outcome(t, 9 + i as u64, commits.then_some(p.ts));
    b.e.resolve(o.clone(), 9 + log.len() as u64).unwrap();
    log.push(Record::Ended(o));
}

fn rows(b: &mut Bench) -> Vec<u8> {
    let r = b.begin(RC);
    let rows = (1..60).filter(|k| b.read(r, &[*k]) == has(b"issued"));
    let rows = rows.collect();
    b.e.rollback(r).unwrap();
    rows
}

/// "Check that we can commit and abort transaction after restart", twice over: what a restart left
/// is there after the next one too.
#[test]
fn a_restart_leaves_the_prepared_to_commit_or_abort() {
    let mut log = vec![];
    let mut b = Bench::new();
    let one = two_rows(&mut b, &mut log, 1);
    let two = two_rows(&mut b, &mut log, 3);
    for _ in 0..2 {
        b = restart(&log);
        assert_eq!(b.e.in_doubt().count(), 2);
    }
    end(&mut b, &mut log, one, true);
    end(&mut b, &mut log, two, false);
    assert_eq!(rows(&mut b), [1, 2]);
    b = restart(&log);
    assert_eq!((b.e.in_doubt().count(), rows(&mut b)), (0, vec![1, 2]));
}

/// "Check recovery of prepared transaction with DDL inside after a hard restart of the primary",
/// and "after a soft restart": the table a prepared `CREATE` made stays locked over it, then is
/// there or not.
#[test]
fn a_prepared_create_keeps_its_lock_over_a_restart() {
    for commits in [true, false] {
        let mut b = Bench::new();
        let t = b.begin(RC);
        let l = b.e.lock_object(t, b"t_009_tbl3", LockMode::Update);
        assert_eq!(l, Ok(Step::Done(())));
        b.write(t, b"catalog", Some(b"t_009_tbl3"));
        b.e.savepoint(t).unwrap();
        b.write(t, &[28], Some(b"issued"));
        let mut log = vec![Record::Prepared(b.prepare(t, 9))];
        b = restart(&log);
        let read = |b: &mut Bench| {
            let u = b.begin(RC);
            let l = b.e.lock_object(u, b"t_009_tbl3", LockMode::KeyShare);
            let is_free = l == Ok(Step::Done(()));
            let row = is_free.then(|| b.read(u, b"catalog"));
            b.e.rollback(u).unwrap();
            row
        };
        assert_eq!(read(&mut b), None, "locked");
        end(&mut b, &mut log, t, commits);
        let there = if commits {
            has(b"t_009_tbl3")
        } else {
            Step::Done(None)
        };
        assert_eq!(read(&mut b), Some(there.clone()));
        b = restart(&log);
        assert_eq!(read(&mut b), Some(there));
        assert_eq!(rows(&mut b), if commits { vec![28] } else { vec![] });
    }
}

/// "Check that WAL replay cleans up its shared memory state and releases locks while replaying
/// transaction commits", and does so for each of several that write the same rows.
#[test]
fn a_replayed_commit_leaves_no_lock_and_no_memory() {
    let mut log = vec![];
    let mut b = Bench::new();
    let bytes = b.e.memory_bytes();
    let one = two_rows(&mut b, &mut log, 9);
    end(&mut b, &mut log, one, false);
    assert_eq!(b.e.memory_bytes(), bytes);
    let two = two_rows(&mut b, &mut log, 9);
    end(&mut b, &mut log, two, true);
    let three = two_rows(&mut b, &mut log, 9);
    b = restart(&log);
    assert_eq!(b.e.in_doubt().count(), 1);
    assert!(matches!(
        b.e.standing(&branch(three)),
        Standing::Prepared(_)
    ));
    end(&mut b, &mut log, three, true);
    b = restart(&log);
    let mut plain = Bench::new();
    for _ in 0..2 {
        let t = plain.begin(RC);
        plain.write(t, &[9], Some(b"issued"));
        plain.write(t, &[10], Some(b"issued"));
        plain.commit(t);
    }
    assert_eq!(b.e.memory_bytes(), plain.e.memory_bytes());
    // Nothing is in the way of the next one.
    let t = b.begin(RC);
    b.write(t, &[9], Some(b"issued"));
    b.write(t, &[10], Some(b"issued"));
    b.prepare(t, 90);
    assert_eq!(b.e.in_doubt().count(), 1);
}
