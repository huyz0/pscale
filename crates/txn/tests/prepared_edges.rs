//! What the engine does at the edges of a prepared transaction and of a commit that waits for the
//! clocks: the byte, the entry or the database next to the one that counts.

mod bench;

use std::time::Duration;

use bench::*;
use pscale_clock::{Bounds, Timestamp};
use pscale_sim::SimTime;
use pscale_txn::{Commit, Memory, Referred, RowOp, RowOps, RowsStop, Settings, Step, TxnError};

const DB: u64 = pscale_txn::SPREAD | 5;

/// Of database [`DB`].
fn key(k: u8) -> [u8; 9] {
    let mut key = [k; 9];
    key[..8].copy_from_slice(&DB.to_be_bytes());
    key
}

fn ms(ms: u64) -> SimTime {
    SimTime::from_nanos(ms * 1_000_000)
}

/// The clock says `now`, wrong by 4 ms at most.
fn tick(b: &mut Bench, now: u64) {
    b.bounded = true;
    b.e.advance_within(Bounds {
        earliest: ms(now - 4),
        latest: ms(now + 4),
    });
}

/// Two that write the catalog's version row, for which no lock is held, wait for no doubt about
/// another key: one's record on its way is no doubt.
#[test]
fn a_doubt_about_one_key_stops_no_commit_of_another() {
    let mut b = Bench::new();
    let t = b.begin(RC);
    b.write(t, b"a", Some(b"2"));
    b.prepare(t, 9);
    let (u, v) = (b.begin(RC), b.begin(RC));
    for t in [u, v] {
        b.e.write_derived(t, b"version", Some(b"x")).unwrap();
        let c = b.e.commit(t, &mut b.log);
        assert!(matches!(c, Ok(Commit::Pending(_))), "{c:?}");
    }
}

/// Whoever replayed a prepare knows that its database is spread.
#[test]
fn a_replayed_prepare_makes_its_database_a_spread_one() {
    let mut b = Bench::new();
    tick(&mut b, 100);
    let t = b.begin(RC);
    b.write(t, &key(1), Some(b"1"));
    let p = b.prepare(t, 9);
    let mut b = Bench::new();
    b.e.replay_prepare(p, 9);
    let t = b.begin(RC);
    b.write(t, &key(2), Some(b"1"));
    let c = b.e.commit(t, &mut b.log);
    assert_eq!(c, Err(TxnError::ClockUnbounded));
}

/// A commit that waits for the clocks holds the memory it had, and none once it is told.
#[test]
fn a_commit_that_waits_is_charged_until_it_is_told() {
    let mut b = Bench::new();
    tick(&mut b, 100);
    let before = b.e.memory_bytes();
    let t = b.begin(RC);
    b.write(t, &key(1), Some(&[1; 100]));
    let open = b.e.memory_bytes() - before;
    b.commit(t);
    let waits = b.e.memory_bytes();
    tick(&mut b, 110);
    assert_eq!(b.e.take_settled().collect::<Vec<_>>(), [t]);
    assert_eq!(waits - b.e.memory_bytes(), open);
}

/// Whoever loses the lead before it told of a commit does not tell of it after.
#[test]
fn a_leader_deposed_tells_of_no_commit() {
    for past_before in [true, false] {
        let mut b = Bench::new();
        tick(&mut b, 100);
        let t = b.begin(RC);
        b.write(t, &key(1), Some(b"1"));
        b.commit(t);
        if past_before {
            tick(&mut b, 110);
        }
        b.e.step_down();
        tick(&mut b, 120);
        assert_eq!(b.e.take_settled().count(), 0, "{past_before}");
    }
}

/// Limits are what still fits.
#[test]
fn a_transaction_at_its_limits_fits() {
    let write = |s: Settings| {
        let mut b = Bench::with(s);
        let t = b.begin(RC);
        let r = b.e.write(t, b"k", Some(&[0; 100]), false);
        (r, b.e.memory_bytes())
    };
    let (_, all) = write(Settings::default());
    let data = Bench::new().e.memory_bytes();
    for short in [0, 1] {
        let (r, _) = write(Settings {
            max_memory_bytes: all - short,
            ..Settings::default()
        });
        let fits = [Ok(Step::Done(())), Err(TxnError::OutOfMemory)];
        assert_eq!(r, fits[short]);
        let (r, _) = write(Settings {
            max_write_bytes: all - data - short,
            ..Settings::default()
        });
        let fits = [Ok(Step::Done(())), Err(TxnError::WriteSetTooLarge)];
        assert_eq!(r, fits[short]);
    }
}

/// A clock is refused past 4.4 times `max_offset` from this node's, and not at it.
#[test]
fn a_clock_as_far_ahead_as_can_be_prepares() {
    for (past, refused) in [(0, false), (1, true)] {
        let mut b = Bench::new();
        let t = b.begin(RC);
        b.write(t, b"a", Some(b"2"));
        let far = ms(b.ms) + Settings::default().max_offset * 44 / 10 + Duration::from_micros(past);
        let far = Timestamp::from_parts(far.as_nanos() / 1_000, 0);
        // An outcome of another group, with nothing here, takes the clock along.
        let u = b.begin_at(RC);
        b.write(u, b"b", Some(b"2"));
        b.prepare(u, 9);
        b.e.resolve(outcome(u, 9, Some(far)), 10).unwrap();
        let r = b.e.prepare(t, parts(t, &[]), |_| {});
        assert_eq!(r.err(), refused.then_some(TxnError::ClockTooFar), "{past}");
    }
}

/// Nor does it commit in one group what other groups' transactions may read: whoever waits until
/// that is shown would wait long. A database of this group alone goes on.
#[test]
fn a_clock_too_far_ahead_commits_nothing_of_a_spread_database() {
    for (past, db, refused) in [(0, DB, false), (1, DB, true), (1, 7, false)] {
        let mut b = Bench::new();
        let t = b.begin(RC);
        let k = [&db.to_be_bytes()[..], b"a"].concat();
        b.write(t, &k, Some(b"2"));
        let far = ms(b.ms) + Settings::default().max_offset * 44 / 10 + Duration::from_micros(past);
        let far = Timestamp::from_parts(far.as_nanos() / 1_000, 0);
        let u = b.begin_at(RC);
        b.write(u, b"b", Some(b"2"));
        b.prepare(u, 9);
        b.e.resolve(outcome(u, 9, Some(far)), 10).unwrap();
        // A clock that is right, as it stood.
        let now = ms(b.ms);
        b.e.advance_within(Bounds {
            earliest: now,
            latest: now,
        });
        let r = b.e.commit(t, &mut b.log);
        assert_eq!(r.err(), refused.then_some(TxnError::ClockTooFar), "{past}");
    }
}

/// A snapshot at the very timestamp of a prepare may have to show it: a scan waits, as a read does.
#[test]
fn a_scan_at_a_prepare_s_timestamp_waits() {
    let mut b = Bench::new();
    let t = b.begin(RC);
    b.write(t, b"a", Some(b"2"));
    let p = b.prepare(t, 9);
    for (ts, waits) in [(p.ts.prev(), false), (p.ts, true)] {
        let r = b.begin(RR);
        b.e.snapshot_at(r, 0, ts).unwrap();
        assert_eq!(b.scan(r) == Step::Wait(t), waits);
        assert_eq!(b.read(r, b"a") == Step::Wait(t), waits);
        b.e.rollback(r).unwrap();
    }
}

/// Who commits over several groups hears of it from one of them: a row that another group still doubts may be
/// there for its next statement, which refers to it.
#[test]
fn a_row_in_doubt_is_waited_for_by_who_refers_to_it() {
    for commits in [true, false] {
        let mut b = Bench::new();
        tick(&mut b, 100);
        let (t, by) = (b.begin(RC), b.begin(RC));
        b.write(t, &key(1), Some(b"1"));
        let view = b.e.view(by).unwrap();
        let there = |r| Ok(Step::Done(Memory::Has(r)));
        let asked = b.e.refer(by, view, (&key(1), None), None, true);
        assert_eq!(asked, there(Referred::Missing), "it is not committed");
        let p = b.prepare(t, 9);
        for waits in [false, true] {
            let asked = b.e.refer(by, view, (&key(1), None), None, waits);
            assert_eq!(asked, Ok(Step::Wait(t)));
        }
        b.e.resolve(outcome(t, 9, commits.then_some(p.ts)), 10)
            .unwrap();
        tick(&mut b, 120);
        assert_eq!(b.e.take_woken(), [by]);
        let asked = b.e.refer(by, view, (&key(1), None), None, true);
        let is = [Referred::Missing, Referred::Kept][usize::from(commits)];
        assert_eq!(asked, there(is));
    }
}

/// Who asks for many rows by [`RowOp::There`] is told to ask for one in doubt alone.
#[test]
fn a_row_in_doubt_is_not_said_to_be_there_or_not() {
    let mut b = Bench::new();
    tick(&mut b, 100);
    let t = b.begin(RC);
    b.write(t, &key(1), Some(b"1"));
    b.commit(t);
    tick(&mut b, 110);
    let by = b.begin(RC);
    let view = b.e.view(by).unwrap();
    let mut ops = RowOps::default();
    ops.push(RowOp::There(&key(1)));
    ops.push(RowOp::There(&key(2)));
    let run = |b: &mut Bench, from| b.e.run_rows(by, view, &ops, (from, 2), None);
    assert_eq!(
        run(&mut b, 0),
        (1, RowsStop::Alone),
        "the second is not there"
    );
    let t = b.begin(RC);
    b.write(t, &key(1), None);
    b.write(t, &key(2), Some(b"2"));
    assert_eq!(run(&mut b, 0), (1, RowsStop::Alone), "nothing is committed");
    let p = b.prepare(t, 9);
    assert_eq!(run(&mut b, 0), (0, RowsStop::Alone));
    assert_eq!(run(&mut b, 1), (1, RowsStop::Alone));
    b.e.resolve(outcome(t, 9, Some(p.ts)), 10).unwrap();
    tick(&mut b, 130);
    assert_eq!(run(&mut b, 0), (0, RowsStop::Alone), "it is gone");
    assert_eq!(run(&mut b, 1), (2, RowsStop::Done));
}
