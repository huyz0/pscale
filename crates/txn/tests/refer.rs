//! A foreign key's look at the row that is referred to ([`Engine::refer`](pscale_txn::Engine::refer)).

mod common;

use common::{H, LEVELS};
use pscale_txn::Isolation::{ReadCommitted, RepeatableRead, Serializable};
use pscale_txn::LockMode::{NoKeyUpdate, Update};
use pscale_txn::Referred::{InSnapshot, Kept, Missing};
use pscale_txn::{Current, Memory, Referred, Step, TxnError, TxnId};

fn is(r: Referred) -> Result<Step<Memory<Referred>>, TxnError> {
    Ok(Step::Done(Memory::Has(r)))
}

/// Asks with and without waiting, which answers the same.
fn refer(h: &mut H, t: TxnId, k: &[u8]) -> Result<Step<Memory<Referred>>, TxnError> {
    let view = h.e.view(t).unwrap();
    let first = h.e.refer(t, view, (k, None), None, false);
    let r = h.e.refer(t, view, (k, None), None, true);
    assert_eq!(first, r);
    r
}

/// As a `DELETE` does it.
fn remove(h: &mut H, t: TxnId, k: &[u8]) {
    let view = h.e.view(t).unwrap();
    let lock = h.e.lock_current(t, view, k, Update);
    assert_eq!(lock, Ok(Step::Done(Current::Same)));
    h.e.write_derived(t, k, None).unwrap();
}

#[test]
fn a_row_that_is_there_keeps_its_key_and_may_change_otherwise() {
    for iso in [ReadCommitted, RepeatableRead] {
        let mut h = H::hermitage();
        let (a, b, other) = (h.begin(iso), h.begin(iso), h.begin(ReadCommitted));
        assert_eq!(refer(&mut h, a, b"1"), is(Kept));
        assert_eq!(refer(&mut h, b, b"1"), is(Kept), "both may");
        assert_eq!(refer(&mut h, a, b"3"), is(Missing));
        let view = h.e.view(other).unwrap();
        let mut lock = |mode| h.e.lock_current(other, view, b"1", mode);
        assert_eq!(lock(NoKeyUpdate), Ok(Step::Done(Current::Same)));
        assert!(matches!(lock(Update), Ok(Step::Wait(_))));
        h.commit(a);
        h.commit(b);
        let lock = h.e.lock_current(other, view, b"1", Update);
        assert_eq!(lock, Ok(Step::Done(Current::Same)));
    }
}

#[test]
fn who_may_remove_it_is_waited_for_and_who_only_changes_it_is_not() {
    let mut h = H::hermitage();
    let (t, gone, other) = (
        h.begin(ReadCommitted),
        h.begin(ReadCommitted),
        h.begin(ReadCommitted),
    );
    let theirs = h.e.view(other).unwrap();
    h.e.lock_current(other, theirs, b"2", NoKeyUpdate).unwrap();
    assert_eq!(refer(&mut h, t, b"2"), is(Kept));
    remove(&mut h, gone, b"1");
    assert_eq!(refer(&mut h, t, b"1"), Ok(Step::Wait(gone)));
    h.commit(gone);
    assert_eq!(refer(&mut h, t, b"1"), is(Missing));
}

#[test]
fn asked_without_waiting_it_takes_no_place_in_the_queue() {
    let mut h = H::hermitage();
    let (t, gone, late) = (
        h.begin(ReadCommitted),
        h.begin(ReadCommitted),
        h.begin(ReadCommitted),
    );
    remove(&mut h, gone, b"1");
    let view = h.e.view(t).unwrap();
    let asked = h.e.refer(t, view, (b"1", None), None, false);
    assert_eq!(asked, Ok(Step::Wait(gone)));
    h.e.rollback(gone).unwrap();
    // It would be behind `t` otherwise, whose request is the older one.
    let theirs = h.e.view(late).unwrap();
    let lock = h.e.lock_current(late, theirs, b"1", Update);
    assert_eq!(lock, Ok(Step::Done(Current::Same)));
}

#[test]
fn a_row_that_is_not_committed_counts_for_its_own_transaction_alone() {
    let mut h = H::hermitage();
    let (a, b) = (h.begin(ReadCommitted), h.begin(ReadCommitted));
    h.try_write(a, b"3", Some(b"30")).unwrap();
    assert_eq!(refer(&mut h, a, b"3"), is(Kept));
    assert_eq!(refer(&mut h, b, b"3"), is(Missing), "and nobody waits");
    remove(&mut h, a, b"1");
    assert_eq!(refer(&mut h, a, b"1"), is(Missing));
    h.commit(a);
    assert_eq!(refer(&mut h, b, b"3"), is(Kept));
}

#[test]
fn one_snapshot_is_asked_where_the_newest_row_is_not_of_it() {
    let mut h = H::hermitage();
    let t = h.begin(RepeatableRead);
    h.e.view(t).unwrap();
    h.setup(&[(b"3", b"30"), (b"2", b"21")]);
    assert_eq!(refer(&mut h, t, b"3"), is(InSnapshot));
    assert_eq!(refer(&mut h, t, b"2"), is(InSnapshot));
    assert_eq!(refer(&mut h, t, b"1"), is(Kept));
    h.commit(t);
    let t = h.begin(Serializable);
    assert_eq!(refer(&mut h, t, b"1"), is(InSnapshot), "its reads are kept");
    remove(&mut h, t, b"1");
    assert_eq!(refer(&mut h, t, b"1"), is(Missing));
}

#[test]
fn a_transaction_that_only_reads_refers_to_nothing() {
    for iso in LEVELS {
        let mut h = H::hermitage();
        let mut opts = pscale_txn::BeginOptions::new(iso);
        opts.read_only = true;
        let t = h.begin_opts(opts);
        let view = h.e.view(t).unwrap();
        let r = h.e.refer(t, view, (b"1", None), None, true);
        assert_eq!(r, Err(TxnError::ReadOnlyTransaction));
    }
}

/// An entry of a unique index and the row that it is of, stored under `heap`.
fn entry(value: &str, heap: u32, own: &str) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let table = [&[7; pscale_txn::INDEX_PREFIX - 4][..], &9u32.to_be_bytes()].concat();
    let key = [&table[..], value.as_bytes()].concat();
    let says = [&[pscale_txn::ROW_FOLLOWS][..], own.as_bytes()].concat();
    let row = pscale_txn::row_behind(&key, heap, &says).unwrap();
    assert_eq!(row[..12], key[..12]);
    assert_eq!(row[12..16], heap.to_be_bytes());
    assert_eq!(&row[16..], own.as_bytes());
    (key, says, row)
}

#[test]
fn the_row_of_an_entry_is_locked_with_it_and_first_waited_for() {
    let mut h = H::hermitage();
    let (key, says, row) = entry("u", 3, "1");
    let (moved, says_moved, other) = entry("u", 3, "2");
    assert_eq!(key, moved);
    h.setup(&[(&key, &says), (&row, b"r")]);
    let (t, gone, late) = (
        h.begin(ReadCommitted),
        h.begin(ReadCommitted),
        h.begin(ReadCommitted),
    );
    // Somebody has the row, and will give it another key.
    let theirs = h.e.view(gone).unwrap();
    h.e.lock_current(gone, theirs, &row, Update).unwrap();
    let view = h.e.view(t).unwrap();
    for waits in [false, true] {
        let asked = h.e.refer(t, view, (&key, Some(3)), None, waits);
        assert_eq!(asked, Ok(Step::Wait(gone)));
    }
    let entry = h.e.lock_object(gone, &key, Update);
    assert_eq!(entry, Ok(Step::Done(())), "nothing is held yet");
    h.e.write_derived(gone, &row, None).unwrap();
    h.e.write_derived(gone, &other, Some(b"r")).unwrap();
    h.e.write_derived(gone, &key, Some(&says_moved)).unwrap();
    h.commit(gone);
    let asked = h.e.refer(t, view, (&key, Some(3)), None, true);
    assert_eq!(asked, is(Kept));
    let theirs = h.e.view(late).unwrap();
    let lock = h.e.lock_current(late, theirs, &other, Update);
    assert_eq!(lock, Ok(Step::Wait(t)));
    let lock = h.e.lock_current(late, theirs, &other, NoKeyUpdate);
    assert_eq!(lock, Ok(Step::Done(Current::Same)));
}

#[test]
fn a_key_is_kept_whatever_became_of_the_row() {
    let mut h = H::hermitage();
    let (t, other) = (h.begin(RepeatableRead), h.begin(ReadCommitted));
    h.e.view(t).unwrap();
    h.setup(&[(b"2", b"21")]);
    assert_eq!(h.e.keep_key(t, b"2"), Ok(Step::Done(())));
    let theirs = h.e.view(other).unwrap();
    let lock = h.e.lock_current(other, theirs, b"2", Update);
    assert_eq!(lock, Ok(Step::Wait(t)));
    assert_eq!(h.e.keep_key(t, b"1"), Ok(Step::Done(())));
    let lock = h.e.lock_current(other, theirs, b"1", NoKeyUpdate);
    assert_eq!(lock, Ok(Step::Done(Current::Same)));
}
