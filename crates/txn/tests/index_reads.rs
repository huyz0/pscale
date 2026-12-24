//! What a transaction does before it reads an index over rows (AC-56, AC-59): it waits for the
//! commits that its snapshot is to see, and SSI hears of the read.

mod common;

use std::ops::ControlFlow;

use common::{H, LEVELS, VecLog};
use pscale_sst::KeyRange;
use pscale_txn::Isolation::{ReadCommitted, Serializable};
use pscale_txn::{Commit, Step, TxnError, TxnId, View};

fn range(from: &[u8], to: &[u8]) -> KeyRange {
    KeyRange {
        start: from.to_vec(),
        end: Some(to.to_vec()),
    }
}

/// The writer's commit is in the log, not yet durable.
#[test]
fn it_waits_for_a_commit_on_its_way_below_its_snapshot() {
    for iso in LEVELS {
        let mut h = H::hermitage();
        let w = h.begin(ReadCommitted);
        let early = h.begin(iso);
        let old = h.e.view(early).unwrap();
        h.write(w, b"1", b"11");
        let pending = h.e.commit(w, &mut VecLog(Vec::new())).unwrap();
        assert!(matches!(pending, Commit::Pending(_)));
        let r = h.begin(iso);
        let view = h.e.view(r).unwrap();
        let read = |h: &mut H, t, v, r| h.e.read_index(t, v, &r).unwrap();
        assert_eq!(read(&mut h, r, view, range(b"0", b"2")), Step::Wait(w));
        // Neither for one of other rows, nor for one it is not to see.
        assert_eq!(read(&mut h, r, view, range(b"2", b"9")), Step::Done(()));
        if iso != ReadCommitted {
            assert_eq!(read(&mut h, early, old, range(b"0", b"2")), Step::Done(()));
        }
        h.e.on_durable(w);
        assert!(h.woken().contains(&r));
        assert_eq!(read(&mut h, r, view, range(b"0", b"2")), Step::Done(()));
    }
}

/// Each reads all rows by an index, and writes one the other read.
#[test]
fn write_skew_through_an_index_is_refused() {
    let mut h = H::hermitage();
    let [t, u] = [(); 2].map(|()| h.begin(Serializable));
    for id in [t, u] {
        let view = h.e.view(id).unwrap();
        assert_eq!(
            h.e.read_index(id, view, &range(b"0", b"9")),
            Ok(Step::Done(()))
        );
    }
    h.write(t, b"1", b"11");
    h.commit(t);
    let failed = h.try_write(u, b"2", Some(b"21"));
    let ended = failed.and_then(|_| h.try_commit(u).map(|_| ()));
    assert_eq!(ended, Err(TxnError::SerializationFailure));
}

/// What `id` wrote to `of` as `view` has it, up to `most` keys.
fn own(h: &mut H, id: TxnId, view: View, of: &KeyRange, most: usize) -> Vec<String> {
    let mut seen = Vec::new();
    let text = |b: &[u8]| String::from_utf8(b.to_vec()).unwrap();
    let visit = |key: &[u8], value: Option<&[u8]>| {
        seen.push(format!("{}={}", text(key), value.map_or("-".into(), text)));
        if seen.len() < most {
            ControlFlow::Continue(())
        } else {
            ControlFlow::Break(())
        }
    };
    h.e.own_writes(id, view, of, visit).unwrap();
    seen
}

/// Each key once, in order, as the view has it, whatever became of it later and whoever else wrote.
#[test]
fn a_transaction_is_given_its_own_writes() {
    let mut h = H::hermitage();
    let [t, other] = [(); 2].map(|()| h.begin(ReadCommitted));
    h.write(other, b"3", b"30");
    h.write(t, b"5", b"50");
    h.write(t, b"2", b"20");
    h.write(t, b"2", b"21");
    h.write(t, b"9", b"90");
    let early = h.e.view(t).unwrap();
    let before = h.e.savepoint(t).unwrap();
    h.try_write(t, b"2", None).unwrap();
    h.write(t, b"4", b"40");
    let late = h.e.view(t).unwrap();
    let all = range(b"0", b"9");
    assert_eq!(own(&mut h, t, early, &all, 9), ["2=21", "5=50"]);
    assert_eq!(own(&mut h, t, late, &all, 9), ["2=-", "4=40", "5=50"]);
    assert_eq!(own(&mut h, t, late, &all, 2), ["2=-", "4=40"]);
    assert_eq!(own(&mut h, t, late, &range(b"4\0", b"6"), 9), ["5=50"]);
    let end = KeyRange {
        start: b"5".to_vec(),
        end: None,
    };
    assert_eq!(own(&mut h, t, late, &end, 9), ["5=50", "9=90"]);
    h.e.rollback_to(t, before).unwrap();
    let now = h.e.view(t).unwrap();
    assert_eq!(own(&mut h, t, now, &all, 9), ["2=21", "5=50"]);
    h.commit(t);
    let gone =
        h.e.own_writes(t, late, &all, |_, _| ControlFlow::Continue(()));
    assert!(gone.is_err());
}
