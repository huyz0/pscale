//! AC-18, step by step on one engine: snapshots taken in another group.

mod bench;

use bench::*;

use pscale_clock::Timestamp;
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
        snapshot_keep: std::time::Duration::from_secs(1),
        ..Settings::default()
    };
    let mut b = Bench::with(keep);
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
