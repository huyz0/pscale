//! AC-18, step by step on one engine: snapshots taken in another group.

mod bench;

use bench::*;

use std::time::Duration;

use pscale_clock::{Bounds, Timestamp};
use pscale_sim::SimTime;
use pscale_txn::{BeginOptions, Current, Isolation, LockMode, Settings, Step, TxnError, TxnId};

/// Moves row `a` to key `c` and commits; a snapshot from before, that no transaction has.
fn moved(b: &mut Bench) -> Timestamp {
    let r = b.begin(RC);
    let before = b.e.view(r).unwrap().ts();
    b.e.rollback(r).unwrap();
    let t = b.begin(RC);
    b.write(t, b"a", None);
    b.write(t, b"c", Some(b"1"));
    b.e.note_move(t, b"a", b"c").unwrap();
    b.commit(t);
    before
}

/// Commits a row of a spread database.
fn spread(b: &mut Bench) {
    let now = SimTime::from_nanos(b.ms * 1_000_000);
    b.e.advance_within(Bounds::around(now, Duration::ZERO));
    let t = b.begin_at(RC);
    let key = [&pscale_txn::SPREAD.to_be_bytes()[..], b"k"].concat();
    b.write(t, &key, Some(b"1"));
    b.commit(t);
}

/// AC-18.
#[test]
fn a_snapshot_from_before_a_forgotten_move_is_refused() {
    let give = |b: &mut Bench, t: TxnId, ts| b.e.snapshot_at(t, 0, ts).map(|m| m.has());
    let mut b = Bench::new();
    let old = moved(&mut b);
    let t = b.begin(RC);
    assert_eq!(give(&mut b, t, old), Err(TxnError::SnapshotTooOld));
    assert_eq!(TxnError::SnapshotTooOld.sqlstate(), "40001");
    // Nothing happened to it: a fresh snapshot will do.
    let fresh = b.e.view(t).unwrap().ts();
    assert_eq!(b.read(t, b"c"), one());
    b.e.statement(t).unwrap();
    assert_eq!(give(&mut b, t, fresh), Ok(Some(())));
    // One that changes nothing need not know where rows went.
    let mut o = BeginOptions::new(RR);
    o.read_only = true;
    let t = b.e.begin(o);
    assert_eq!(give(&mut b, t, old), Ok(Some(())));
    assert_eq!(b.read(t, b"a"), one());

    let keep = Settings {
        snapshot_keep: Duration::from_secs(1),
        ..Settings::default()
    };
    // Only from the first use of a spread database on: here a snapshot, which is refused.
    let mut b = Bench::with(keep);
    let old = moved(&mut b);
    let t = b.begin(RC);
    let first = b.e.snapshot_at(t, pscale_txn::SPREAD, old);
    assert_eq!(first, Err(TxnError::SnapshotTooOld));
    let (from, to) = (b.begin(RC), b.begin(RC));
    let old = b.e.view(from).unwrap().ts();
    b.e.rollback(from).unwrap();
    b.write(to, b"c", None);
    b.write(to, b"d", Some(b"1"));
    b.e.note_move(to, b"c", b"d").unwrap();
    b.commit(to);
    assert_eq!(give(&mut b, t, old), Ok(Some(())));

    let mut b = Bench::with(keep);
    spread(&mut b);
    let old = moved(&mut b);
    let t = b.begin(RC);
    assert_eq!(give(&mut b, t, old), Ok(Some(())));
    let view = b.e.view(t).unwrap();
    assert_eq!(view.ts(), old);
    assert_eq!(
        b.e.lock_current(t, view, b"a", LockMode::Update),
        Ok(Step::Done(Current::Changed(Box::from(&b"c"[..]))))
    );
    b.e.rollback(t).unwrap();
    // After a while it is let go with the next commit.
    b.ms += 2_000;
    b.put(b"b", b"2");
    b.put(b"b", b"3");
    let t = b.begin(RC);
    assert_eq!(give(&mut b, t, old), Err(TxnError::SnapshotTooOld));

    // Not when that would cost commits their memory.
    let mut b = Bench::with(Settings {
        max_memory_bytes: 1_800,
        ..keep
    });
    spread(&mut b);
    b.put(b"b", &[0; 900]);
    let old = moved(&mut b);
    let t = b.begin(RC);
    assert_eq!(give(&mut b, t, old), Err(TxnError::SnapshotTooOld));
}

#[test]
fn commits_replayed_or_led_before_may_hide_moves() {
    let mut b = Bench::new();
    let t = b.begin(RC);
    let old = b.e.view(t).unwrap().ts();
    let ts = b.put(b"a", b"2");
    let mut f = Bench::with(Settings::default());
    f.e.replay(b.log.0.last().unwrap()).unwrap();
    let t = f.begin(RC);
    assert_eq!(f.e.snapshot_at(t, 0, old), Err(TxnError::SnapshotTooOld));
    assert!(f.e.snapshot_at(t, 0, ts).is_ok());

    // Its own moves go with its leadership.
    let mut b = Bench::new();
    let reader = b.begin(RR);
    b.read(reader, b"b");
    let old = moved(&mut b);
    b.e.step_down();
    assert_eq!(b.e.moved_bytes(), 0);
    let t = b.begin(RC);
    assert_eq!(b.e.snapshot_at(t, 0, old), Err(TxnError::SnapshotTooOld));
}

#[test]
fn later_commits_are_above_a_snapshot_from_a_clock_ahead() {
    let mut b = Bench::new();
    let t = b.begin(RR);
    // 2.4 times `max_offset`, and no more.
    let far = b.ms * 1_000 + 24_000;
    let u = b.e.begin(BeginOptions::new(RR));
    let r = b.e.snapshot_at(u, 0, Timestamp::from_parts(far, 1));
    assert_eq!(r, Err(TxnError::ClockTooFar));
    assert_eq!(TxnError::ClockTooFar.sqlstate(), "58000");
    let ahead = Timestamp::from_parts(far, 0);
    assert!(b.e.snapshot_at(t, 0, ahead).is_ok());
    assert!(b.put(b"a", b"2") > ahead);
    assert_eq!(b.read(t, b"a"), one());
    let t = b.begin(Isolation::Serializable);
    let r = b.e.snapshot_at(t, 0, ahead);
    assert_eq!(r, Err(TxnError::SerializableAcrossGroups));
}

/// AC-443: one that has not read takes the snapshot of another, whatever the machine's clock says.
#[test]
fn a_transaction_takes_the_snapshot_of_another() {
    let mut b = Bench::new();
    b.put(b"a", b"1");
    let (other, t) = (b.begin(RR), b.begin(RR));
    let ts = b.e.view(other).unwrap().ts();
    b.put(b"a", b"2");
    assert_eq!(b.e.has_read(t), Ok(false));
    // A lock alone is none.
    assert_eq!(
        b.e.lock_object(t, b"o", LockMode::KeyShare),
        Ok(Step::Done(()))
    );
    assert_eq!(b.e.has_read(t), Ok(false));
    let take = |b: &mut Bench, t, ts| b.e.snapshot_of(t, 0, ts).map(|m| m.has());
    // No transaction can have had one so late, and `t` is as it was.
    let late = Timestamp::from_parts(ts.micros() + 1_000_000, 0);
    assert_eq!(take(&mut b, t, late), Ok(Some(false)));
    assert_eq!(b.e.has_read(t), Ok(false));
    assert_eq!(take(&mut b, t, ts), Ok(Some(true)));
    assert_eq!(b.read(t, b"a"), one());
    assert_eq!(b.e.has_read(t), Ok(true));
    let t = b.begin(RC);
    b.write(t, b"b", None);
    b.e.statement(t).unwrap();
    assert_eq!(b.e.has_read(t), Ok(true));
    // Commits here are from a clock that was ahead, as after it was set back.
    b.ms += 60_000;
    b.put(b"a", b"3");
    let mut f = Bench::new();
    f.e.replay(b.log.0.last().unwrap()).unwrap();
    let (other, t) = (f.begin(RR), f.begin(RR));
    let ts = f.e.view(other).unwrap().ts();
    assert_eq!(take(&mut f, t, ts), Ok(Some(true)));
    let t = f.begin(RR);
    assert_eq!(f.e.snapshot_at(t, 0, ts), Err(TxnError::ClockTooFar));
}
