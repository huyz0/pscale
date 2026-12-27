//! Many operations on rows as one list: it does what one call for each does.

mod common;

use std::ops::Bound;

use common::{H, LEVELS};
use pscale_sim::Entropy;
use pscale_txn::Isolation::{ReadCommitted, RepeatableRead};
use pscale_txn::LockMode::{NoKeyUpdate, Update};
use pscale_txn::{
    Current, IfHeld, Insert, Memory, Referred, RowOp, RowOps, RowsStop, Step, TxnError, TxnId, View,
};

const INSERTED: Result<Step<Memory<Insert>>, TxnError> =
    Ok(Step::Done(Memory::Has(Insert::Inserted)));

const KEPT: Result<Step<Memory<Referred>>, TxnError> = Ok(Step::Done(Memory::Has(Referred::Kept)));

/// What a list and calls one by one leave behind: the transaction's rows, or its error.
type Left = Result<Vec<(String, String)>, TxnError>;

/// Runs `ops` one by one, passing over what waits or is not as usual, as a caller that does nothing
/// about them; and how many calls were as usual.
fn one_by_one(h: &mut H, t: TxnId, view: View, ops: &RowOps) -> (Left, Vec<usize>) {
    let mut alone = Vec::new();
    for i in 0..ops.len() {
        let usual = match ops.get(i) {
            RowOp::Lock(k, m) => {
                (h.e.lock_current(t, view, k, m)).map(|s| s == Step::Done(Current::Same))
            }
            RowOp::Object(k, m) => h.e.lock_object(t, k, m).map(|s| s == Step::Done(())),
            RowOp::Seen(k) => Ok(h.e.is_as_seen(t, view, k)),
            RowOp::Insert(k, v) => Ok(h.e.insert_unique(t, k, v, None)).map(|r| r == INSERTED),
            RowOp::Put(k, v) => h.e.write_derived(t, k, Some(v)).map(|()| true),
            RowOp::Fresh(k, v) => match h.e.read_latest(t).map(|r| r.own(k)) {
                Ok(false) => h.e.write_derived(t, k, Some(v)).map(|()| true),
                r => r.map(|_| false),
            },
            RowOp::Delete(k) => h.e.write_derived(t, k, None).map(|()| true),
            RowOp::Moved(a, b) => h.e.note_move(t, a, b).map(|()| true),
            RowOp::Refer(k, heap) => {
                Ok(h.e.refer(t, view, (k, heap), None, false)).map(|r| r == KEPT)
            }
            RowOp::There(k) => {
                (h.e.read_latest(t)).map(|r| matches!(r.get(k), Memory::Has(Some(_))))
            }
            RowOp::Take(..) => Ok(false),
        };
        match usual {
            Ok(true) => {}
            Ok(false) => {
                h.e.cancel_wait(t);
                alone.push(i);
            }
            Err(e) => return (Err(e), alone),
        }
    }
    (Ok(rows_of(h, t)), alone)
}

fn rows_of(h: &mut H, t: TxnId) -> Vec<(String, String)> {
    let mut rows = Vec::new();
    let all = (Bound::Unbounded, Bound::Unbounded);
    let r = h.e.scan_latest(t, all.0, all.1, |k, v| {
        let text = |b: &[u8]| String::from_utf8(b.to_vec()).unwrap();
        rows.push((text(k), text(v)));
        std::ops::ControlFlow::Continue(())
    });
    assert_eq!(r, Ok(Step::Done(Memory::Has(()))));
    rows
}

/// A list does what one call for each operation does, and stops at each that is not as usual.
#[test]
fn a_list_of_operations_does_what_each_alone_does() {
    let (mut stops, mut errors) = (0, 0);
    for seed in 0..3_000 {
        let mut rng = Entropy::new(seed);
        let iso = LEVELS[rng.below(3) as usize];
        let mut ops = RowOps::default();
        for i in 0..rng.below(12) {
            let key = [b'0' + rng.below(8) as u8];
            let to = [b'0' + rng.below(8) as u8];
            let value = i.to_string();
            let mode = if rng.chance(0.5) { NoKeyUpdate } else { Update };
            ops.push(match rng.below(12) {
                0 | 1 => RowOp::Insert(&key, value.as_bytes()),
                2 => RowOp::Lock(&key, mode),
                3 => RowOp::Put(&key, value.as_bytes()),
                4 => RowOp::Delete(&key),
                5 => RowOp::Fresh(&key, value.as_bytes()),
                6 => RowOp::Moved(&key, &to),
                7 => RowOp::Seen(&key),
                8 => RowOp::Refer(&key, None),
                9 => RowOp::There(&key),
                10 => RowOp::Take(&key, value.as_bytes()),
                _ => RowOp::Object(&key, mode),
            });
        }
        let (held, late) = (rng.below(8) as u8, rng.below(8) as u8);
        let start = || {
            let mut h = H::hermitage();
            h.setup(&[(b"5", b"50"), (b"6", b"60")]);
            let t = h.begin(iso);
            let view = h.e.view(t).unwrap();
            h.setup(&[(&[b'0' + late], b"late")]);
            let other = h.begin(ReadCommitted);
            h.try_write(other, &[b'0' + held], Some(b"held")).unwrap();
            (h, t, view)
        };
        let (mut a, t, view) = start();
        let (left, alone) = one_by_one(&mut a, t, view, &ops);
        let (mut b, u, view) = start();
        let (mut from, mut stopped) = (0, Vec::new());
        let got = loop {
            match b.e.run_rows(u, view, &ops, (from, ops.len()), None) {
                (n, RowsStop::Done) => {
                    assert_eq!(n, ops.len());
                    break Ok(rows_of(&mut b, u));
                }
                (n, RowsStop::Alone) => {
                    b.e.cancel_wait(u);
                    stopped.push(n);
                    from = n + 1;
                }
                (_, RowsStop::Failed(e)) => break Err(e),
                (_, RowsStop::Below(_)) => unreachable!("no files"),
            }
        };
        assert_eq!((&got, &stopped), (&left, &alone), "seed {seed} {ops:?}");
        stops += stopped.len();
        errors += usize::from(got.is_err());
    }
    assert!(stops > 1_000 && errors > 100, "{stops} {errors}");
}

#[test]
fn a_list_knows_the_room_it_takes() {
    let mut ops = RowOps::default();
    assert_eq!((ops.capacity(), ops.bytes()), (0, 0));
    (0..1_000).for_each(|_| ops.push(RowOp::Put(b"key", b"value")));
    // Eight bytes each, a kind and two places; a vector that grows has at most twice what it needs.
    assert_eq!(ops.bytes(), 8_000);
    let room = ops.capacity();
    assert!((32_000..=64_000).contains(&room), "{room}");
    ops.clear();
    assert_eq!((ops.bytes(), ops.len(), ops.capacity()), (0, 0, room));
}

/// Rows are locked in order until enough are, each as it would be alone; what is done about one that
/// another transaction has is for the caller to say.
#[test]
fn rows_are_locked_until_enough_are() {
    let start = |iso| {
        let mut h = H::hermitage();
        h.setup(&[
            (b"1", b"1"),
            (b"2", b"2"),
            (b"3", b"3"),
            (b"4", b"4"),
            (b"5", b"5"),
        ]);
        let t = h.begin(iso);
        let view = h.e.view(t).unwrap();
        h.setup(&[(b"3", b"late")]);
        let other = h.begin(ReadCommitted);
        h.try_write(other, b"2", Some(b"held")).unwrap();
        (h, t, view, other)
    };
    let mut ops = RowOps::default();
    for k in [b"1", b"2", b"3", b"4", b"5"] {
        ops.push(RowOp::Lock(k, Update));
    }
    let changed = || Current::Changed(Box::from(&b"3"[..]));
    let (mut h, t, view, other) = start(ReadCommitted);
    let mut found = Vec::new();
    let lock = |h: &mut H, how, found: &mut Vec<Current>| h.e.lock_rows(t, view, &ops, how, found);
    assert_eq!(
        lock(&mut h, (IfHeld::Skip, 2, 9), &mut found),
        Ok(Step::Done(()))
    );
    assert_eq!(found, [Current::Same, Current::Held, changed()]);
    // The fourth is nobody's yet.
    let third = h.begin(ReadCommitted);
    let now = h.e.view(third).unwrap();
    assert_eq!(
        h.e.lock_current(third, now, b"4", Update),
        Ok(Step::Done(Current::Same))
    );
    assert_eq!(
        lock(&mut h, (IfHeld::Skip, 2, 9), &mut found),
        Ok(Step::Done(()))
    );
    assert_eq!(found.len(), 3, "it has enough");
    assert_eq!(
        lock(&mut h, (IfHeld::Skip, 9, 1), &mut found),
        Ok(Step::Done(()))
    );
    assert_eq!(found[3..], [Current::Held], "one a turn");
    assert_eq!(
        lock(&mut h, (IfHeld::Skip, 9, 9), &mut found),
        Ok(Step::Done(()))
    );
    assert_eq!(found[4..], [Current::Same]);
    found.clear();
    assert_eq!(
        lock(&mut h, (IfHeld::Stop, 9, 9), &mut found),
        Ok(Step::Done(()))
    );
    assert_eq!(found, [Current::Same, Current::Held]);
    found.clear();
    assert_eq!(
        lock(&mut h, (IfHeld::Wait, 9, 9), &mut found),
        Ok(Step::Wait(other))
    );
    assert_eq!(found, [Current::Same]);
    // It is in the queue, and has the row when that is free.
    h.e.rollback(other).unwrap();
    assert_eq!(
        lock(&mut h, (IfHeld::Wait, 3, 9), &mut found),
        Ok(Step::Done(()))
    );
    assert_eq!(found, [Current::Same, Current::Same, changed()]);

    let (mut h, t, view, _) = start(RepeatableRead);
    let mut found = Vec::new();
    let got =
        h.e.lock_rows(t, view, &ops, (IfHeld::Skip, 9, 9), &mut found);
    assert_eq!(got, Err(TxnError::SerializationFailure));
    assert_eq!(found, [Current::Same, Current::Held]);
}
