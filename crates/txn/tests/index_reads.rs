//! What a transaction does before it reads an index over rows (AC-56, AC-59): it waits for the
//! commits that its snapshot is to see, and SSI hears of the read.

mod common;

use std::ops::ControlFlow;

use common::{H, LEVELS, VecLog};
use pscale_sst::KeyRange;
use pscale_txn::Isolation::{ReadCommitted, Serializable};
use pscale_txn::{Commit, Sought, Step, TxnError, TxnId, View};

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
        let read = |h: &mut H, t, v, r| h.e.read_index(t, v, &r, None).unwrap();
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
            h.e.read_index(id, view, &range(b"0", b"9"), None),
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

/// A search for the rows whose value has this byte in it.
fn with(byte: u8) -> Sought {
    Sought::new(9, 1, move |row| row.contains(&byte))
}

/// When a transaction searches: before another writes, once it has, or once that is committed.
#[derive(Clone, Copy, Debug, PartialEq)]
enum When {
    Before,
    Beside,
    After,
}

/// `t` searches for `byte` and writes a row that `u` read, which writes `row` to a key in the range that
/// `t` searched, or over what is there. Whether both commit.
fn both_commit(when: When, byte: u8, key: &[u8], row: Option<&[u8]>) -> bool {
    let mut h = H::hermitage();
    let [t, u] = [(); 2].map(|()| h.begin(Serializable));
    let views = [t, u].map(|id| h.e.view(id).unwrap());
    let search = |h: &mut H| {
        let sought = with(byte);
        let read =
            h.e.read_index(t, views[0], &range(b"0", b"8"), Some(&sought));
        assert_eq!(read, Ok(Step::Done(())));
    };
    if when == When::Before {
        search(&mut h);
    }
    let read = h.e.read_at(u, views[1], b"9").unwrap();
    assert!(matches!(read, Step::Done(_)));
    h.try_write(u, key, row).unwrap();
    if when == When::Beside {
        search(&mut h);
    }
    h.commit(u);
    if when == When::After {
        search(&mut h);
    }
    let done = h.try_write(t, b"9", Some(b"x"));
    let done = done.and_then(|_| h.try_commit(t).map(|_| ()));
    assert!(matches!(done, Ok(()) | Err(TxnError::SerializationFailure)));
    done.is_ok()
}

#[test]
fn a_search_is_disturbed_only_by_what_it_would_find() {
    for when in [When::Before, When::Beside, When::After] {
        assert!(!both_commit(when, b'a', b"5", Some(b"cat")), "{when:?}");
        assert!(both_commit(when, b'a', b"5", Some(b"dog")), "{when:?}");
        // Out of its range.
        assert!(both_commit(when, b'a', b"8", Some(b"cat")), "{when:?}");
        // What it found it reads by key; here it did not.
        assert!(both_commit(when, b'a', b"1", None), "{when:?}");
        assert!(!both_commit(when, b'a', b"1", Some(b"cat")), "{when:?}");
    }
}

/// So many rows are not tested under the engine's lock.
#[test]
fn a_search_beside_very_many_writes_is_disturbed() {
    let commit = |rows: u32| {
        let mut h = H::hermitage();
        let [t, u] = [(); 2].map(|()| h.begin(Serializable));
        let views = [t, u].map(|id| h.e.view(id).unwrap());
        h.e.read_at(u, views[1], b"9").unwrap();
        for n in 0..rows {
            h.write(u, format!("5{n}").as_bytes(), b"dog");
        }
        let sought = with(b'a');
        h.e.read_index(t, views[0], &range(b"0", b"8"), Some(&sought))
            .unwrap();
        h.commit(u);
        let done = h.try_write(t, b"9", Some(b"x"));
        done.and_then(|_| h.try_commit(t).map(|_| ()))
    };
    assert_eq!(commit(256), Ok(()));
    assert_eq!(commit(257), Err(TxnError::SerializationFailure));
}

/// A write that `ROLLBACK TO` can bring back is what a search did not see, as much as one that is there.
#[test]
fn what_a_savepoint_keeps_is_found_beside_what_is_written_over_it() {
    // What is written before the savepoint, after it, and whether both transactions then commit.
    let commit = |before: &[&[u8]], after: Option<&[u8]>, back: bool| {
        let mut h = H::hermitage();
        let [t, u] = [(); 2].map(|()| h.begin(Serializable));
        let views = [t, u].map(|id| h.e.view(id).unwrap());
        h.e.read_at(u, views[1], b"9").unwrap();
        for row in before {
            h.write(u, b"5", row);
        }
        // So that the keys do not rise.
        h.write(u, b"4", b"dog");
        let saved = h.e.savepoint(u).unwrap();
        h.try_write(u, b"5", after).unwrap();
        h.e.read_index(t, views[0], &range(b"0", b"8"), Some(&with(b'a')))
            .unwrap();
        if back {
            h.e.rollback_to(u, saved).unwrap();
        }
        h.commit(u);
        let done = h.try_write(t, b"9", Some(b"x"));
        done.and_then(|_| h.try_commit(t).map(|_| ())).is_ok()
    };
    for after in [Some(&b"dog"[..]), None] {
        assert!(!commit(&[b"cat"], after, true), "{after:?}");
        assert!(commit(&[b"dog"], after, true), "{after:?}");
        // This one nothing brings back.
        assert!(commit(&[b"cat", b"dog"], after, true), "{after:?}");
    }
    assert!(!commit(&[b"dog"], Some(b"cat"), false));
}
