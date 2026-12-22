//! AC-11, step by step on one engine: the commit wait of a database spread over groups.

mod bench;

use std::time::Duration;

use bench::*;
use pscale_clock::{Bounds, Timestamp};
use pscale_sim::SimTime;
use pscale_txn::{
    Commit, Current, Insert, LockMode, Memory, RowLock, Settings, Standing, Step, TxnError, TxnId,
    WaitPolicy,
};

const SPREAD: u64 = 7;
const ERROR: Duration = Duration::from_millis(5);

fn key(db: u64, k: u8) -> Vec<u8> {
    [&db.to_be_bytes()[..], &[k]].concat()
}

/// An engine whose clock may be 5 ms wrong, at 100 ms.
fn bench() -> Bench {
    let mut b = Bench::with(Settings::default());
    b.e.set_spread(SPREAD, true);
    at(&mut b, 100_000);
    b
}

/// The clock reads `micros`.
fn at(b: &mut Bench, micros: u64) {
    let now = SimTime::from_nanos(micros * 1_000);
    b.bounded = true;
    b.e.advance_within(Bounds::around(now, ERROR));
}

/// Commits a write of `k`, durably; whether its client may hear of it.
fn put(b: &mut Bench, k: &[u8], v: Option<&[u8]>) -> (TxnId, Timestamp, bool) {
    let t = b.begin(RC);
    b.write(t, k, v);
    let Ok(Commit::Pending(ts)) = b.e.commit(t, &mut b.log) else {
        panic!("it had writes");
    };
    let told = b.e.on_durable(t);
    (t, ts, told)
}

fn settled(b: &mut Bench) -> Vec<TxnId> {
    b.e.take_settled().collect()
}

#[test]
fn a_commit_is_neither_answered_nor_shown_before_every_clock_is_past_it() {
    let mut b = bench();
    let k = key(SPREAD, 1);
    let (first, ts, told) = put(&mut b, &k, Some(b"1"));
    assert!(!told);
    // Its timestamp comes from the latest time it may be.
    assert_eq!(ts.micros(), 105_000);
    let (r, l, c, i) = (b.begin(RC), b.begin(RC), b.begin(RC), b.begin(RC));
    assert_eq!(b.read(r, &k), Step::Wait(first));
    assert_eq!(b.scan(r), Step::Wait(first));
    let update = LockMode::Update;
    assert_eq!(b.lock(l, &k, update), Ok(Step::Wait(first)));
    let view = b.e.view(c).unwrap();
    assert_eq!(b.e.lock_current(c, view, &k, update), Ok(Step::Wait(first)));
    let taken = b.e.insert_unique(i, &k, b"2", None);
    assert!(matches!(taken, Ok(Step::Wait(w)) if w == first));
    let skip = b.e.lock_row(r, &k, update, WaitPolicy::SkipLocked);
    assert_eq!(skip, Ok(Step::Done(RowLock::Skipped)));
    let now = b.e.lock_row(r, &k, update, WaitPolicy::NoWait);
    assert_eq!(now, Err(TxnError::LockNotAvailable));
    // The clock's earliest time is the commit's own: another's may still be there.
    at(&mut b, 110_000);
    assert!(settled(&mut b).is_empty());
    assert_eq!(b.lock(l, &k, update), Ok(Step::Wait(first)));
    at(&mut b, 110_001);
    assert_eq!(settled(&mut b), [first]);
    let woken = b.e.take_woken();
    assert!([l, c, i].iter().all(|t| woken.contains(t)), "{woken:?}");
    let r = b.begin(RC);
    assert_eq!(b.read(r, &k), one());
    // The statement's view is above it.
    let c = b.e.lock_current(c, view, &k, LockMode::KeyShare);
    assert_eq!(c, Ok(Step::Done(Current::Same)));
    let taken = b.e.insert_unique(i, &k, b"2", None).unwrap();
    assert!(matches!(taken, Step::Done(Memory::Has(Insert::Exists))));
}

#[test]
fn a_deleted_row_is_not_reported_gone_before_that() {
    let mut b = bench();
    let k = key(SPREAD, 1);
    put(&mut b, &k, Some(b"1"));
    at(&mut b, 120_000);
    let old = b.begin(RC);
    let view = b.e.view(old).unwrap();
    let (gone, ..) = put(&mut b, &k, None);
    let update = LockMode::Update;
    assert_eq!(b.lock(old, &k, update), Ok(Step::Wait(gone)));
    let c = b.e.lock_current(old, view, &k, update);
    assert_eq!(c, Ok(Step::Wait(gone)));
    // A snapshot from before it reads on.
    assert_eq!(b.read(old, &k), one());
    at(&mut b, 140_000);
    let c = b.e.lock_current(old, view, &k, update);
    assert_eq!(c, Ok(Step::Done(Current::Deleted)));
}

#[test]
fn a_database_inside_one_group_waits_for_nothing() {
    let mut b = bench();
    let k = key(SPREAD + 1, 1);
    let (_, _, told) = put(&mut b, &k, Some(b"1"));
    assert!(told);
    let r = b.begin(RC);
    assert_eq!(b.read(r, &k), one());
    // Nor does one that is spread no more.
    b.e.set_spread(SPREAD, false);
    assert!(put(&mut b, &key(SPREAD, 1), Some(b"1")).2);
}

#[test]
fn an_outcome_waits_too() {
    let mut b = bench();
    let k = key(SPREAD, 1);
    let t = b.begin(RC);
    b.write(t, &k, Some(b"1"));
    let p = b.prepare(t, 9);
    // Another group's prepare was later.
    let ts = Timestamp::from_parts(p.ts.micros() + 1_000, 3);
    b.e.resolve(outcome(t, 9, Some(ts)), 10).unwrap();
    assert_eq!(b.e.standing(&branch(t)), Standing::None, "out of doubt");
    let r = b.begin(RC);
    assert_eq!(b.read(r, &k), Step::Wait(t));
    at(&mut b, 111_001);
    assert_eq!(b.read(r, &k), one());
    assert!(settled(&mut b).is_empty(), "its client asks elsewhere");
    // An abort shows nothing, and nobody waits.
    let t = b.begin(RC);
    b.write(t, &k, Some(b"2"));
    b.prepare(t, 11);
    b.e.resolve(outcome(t, 11, None), 12).unwrap();
    assert_eq!(b.read(r, &k), one());
}

#[test]
fn without_a_bound_a_spread_database_takes_no_writes() {
    let mut b = Bench::with(Settings::default());
    b.e.set_spread(SPREAD, true);
    for prepare in [false, true] {
        let t = b.begin(RC);
        b.write(t, &key(SPREAD, 1), Some(b"1"));
        let r = if prepare {
            let p = b.e.prepare(t, parts(t, &[]), |_| panic!("not logged"));
            p.map(|_| ())
        } else {
            b.e.commit(t, &mut b.log).map(|_| ())
        };
        assert_eq!(r, Err(TxnError::ClockUnbounded));
        assert_eq!(b.e.standing(&branch(t)), Standing::None);
    }
    assert_eq!(TxnError::ClockUnbounded.sqlstate(), "58000");
    b.put(&key(1, 1), b"1");
}

#[test]
fn a_leader_deposed_while_it_waits_does_not_know() {
    let mut b = bench();
    let (t, ..) = put(&mut b, &key(SPREAD, 1), Some(b"1"));
    assert_eq!(b.e.step_down(), [t]);
    at(&mut b, 200_000);
    assert!(settled(&mut b).is_empty());
    let mut other = bench();
    put(&mut other, &key(SPREAD + 1, 1), Some(b"1"));
    assert_eq!(b.e.memory_bytes(), other.e.memory_bytes(), "nothing held");
}
