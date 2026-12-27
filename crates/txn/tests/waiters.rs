//! Who hears of a row's change when several wait for it, and who has it next.

mod common;

use common::{H, LEVELS};
use pscale_txn::Isolation::ReadCommitted;
use pscale_txn::LockMode::{NoKeyUpdate, Share, Update};
use pscale_txn::WaitPolicy::Block;
use pscale_txn::{Branch, Current, Insert, Memory, RowLock, Step, TxnError, TxnParts};

const INSERTED: Result<Step<Memory<Insert>>, TxnError> =
    Ok(Step::Done(Memory::Has(Insert::Inserted)));

fn changed(key: &[u8]) -> Result<Step<Current>, TxnError> {
    Ok(Step::Done(Current::Changed(Box::from(key))))
}

/// Postgres: of two `UPDATE`s that wait for one row, the first to come gets it first, and the
/// next has it once that one ends or finds it gone.
#[test]
fn a_row_goes_to_who_waited_longest() {
    let mut h = H::hermitage();
    let [a, b, c, d] = [(); 4].map(|()| h.begin(ReadCommitted));
    let [vb, vc, vd] = [b, c, d].map(|t| h.e.view(t).unwrap());
    let lock = |h: &mut H, t, view| h.e.lock_current(t, view, b"1", NoKeyUpdate);
    h.try_write(a, b"1", Some(b"11")).unwrap();
    for (t, view) in [(b, vb), (c, vc), (d, vd)] {
        assert_eq!(lock(&mut h, t, view), Ok(Step::Wait(a)));
    }
    h.commit(a);
    assert_eq!(h.woken(), vec![b]);
    assert_eq!(lock(&mut h, c, vc), Ok(Step::Wait(b)), "it may not pass");
    assert_eq!(lock(&mut h, b, vb), changed(b"1"));
    h.try_write(b, b"1", None).unwrap();
    assert!(h.woken().is_empty());
    h.commit(b);
    // The row is gone: everyone may know.
    assert_eq!(h.woken(), vec![c, d]);
    let deleted = Ok(Step::Done(Current::Deleted));
    assert_eq!(lock(&mut h, d, vd), deleted);
    assert_eq!(lock(&mut h, c, vc), deleted);
}

/// Postgres: whoever waits for a row that is gone, or above READ COMMITTED for one that changed,
/// is told when that commits, not when those who came before are done with the row.
#[test]
fn a_waiter_with_its_answer_does_not_wait_its_turn() {
    for iso in LEVELS {
        for value in [Some(&b"11"[..]), None] {
            let mut h = H::hermitage();
            let [a, first] = [(); 2].map(|()| h.begin(ReadCommitted));
            let last = h.begin(iso);
            let views = [first, last].map(|t| h.e.view(t).unwrap());
            h.try_write(a, b"1", value).unwrap();
            let wait = Ok(Step::Wait(a));
            // The first is to insert if the row is gone: it then holds the key.
            let insert = |h: &mut H| h.e.insert_unique(first, b"1", b"new", None);
            let lock = |h: &mut H, t, view| h.e.lock_current(t, view, b"1", Update);
            if value.is_none() {
                assert_eq!(insert(&mut h), Ok(Step::Wait(a)));
            } else {
                assert_eq!(lock(&mut h, first, views[0]), wait);
            }
            assert_eq!(lock(&mut h, last, views[1]), wait);
            h.commit(a);
            let told = iso != ReadCommitted || value.is_none();
            let woken = if told { vec![first, last] } else { vec![first] };
            assert_eq!(h.woken(), woken, "{iso:?} {value:?}");
            if value.is_none() {
                assert_eq!(insert(&mut h), INSERTED);
            } else {
                assert_eq!(lock(&mut h, first, views[0]), changed(b"1"));
            }
            let want = match (iso, value) {
                (ReadCommitted, Some(_)) => Ok(Step::Wait(first)),
                (ReadCommitted, None) => Ok(Step::Done(Current::Deleted)),
                (_, Some(_)) => Err(TxnError::SerializationFailure),
                (_, None) => Err(TxnError::ConcurrentDelete),
            };
            assert_eq!(lock(&mut h, last, views[1]), want, "{iso:?} {value:?}");
        }
    }
}

/// Postgres: an INSERT waits for the key's writer alone. Once that one ends and the key is
/// taken it says so, whoever waits for the row or holds it.
#[test]
fn an_insert_hears_of_the_end_of_the_key_s_writer() {
    for (end, value) in [
        ("commit", Some(&b"11"[..])),
        ("abort", None),
        ("back", None),
    ] {
        let mut h = H::hermitage();
        let [a, locks, inserts] = [(); 3].map(|()| h.begin(ReadCommitted));
        let view = h.e.view(locks).unwrap();
        let back = h.e.savepoint(a).unwrap();
        h.try_write(a, b"1", value).unwrap();
        let lock = |h: &mut H| h.e.lock_current(locks, view, b"1", Update);
        let insert = |h: &mut H| h.e.insert_unique(inserts, b"1", b"new", None);
        assert_eq!(lock(&mut h), Ok(Step::Wait(a)));
        assert_eq!(insert(&mut h), Ok(Step::Wait(a)));
        assert_eq!(insert(&mut h), Ok(Step::Wait(a)), "asked twice");
        match end {
            "commit" => h.commit(a),
            "abort" => h.e.rollback(a).unwrap(),
            _ => h.e.rollback_to(a, back).unwrap(),
        }
        let mut woken = h.woken();
        woken.sort_unstable();
        assert_eq!(woken, vec![locks, inserts], "{end}");
        assert!(matches!(lock(&mut h), Ok(Step::Done(_))), "{end}");
        let exists = Ok(Step::Done(Memory::Has(Insert::Exists)));
        assert_eq!(insert(&mut h), exists, "{end}");
    }
}

/// A row replaced by another under its key, in one commit, is gone all the same.
#[test]
fn whoever_waits_for_a_replaced_row_hears_that_it_is_gone() {
    let mut h = H::hermitage();
    let [a, b, c] = [(); 3].map(|()| h.begin(ReadCommitted));
    let [vb, vc] = [b, c].map(|t| h.e.view(t).unwrap());
    h.try_write(a, b"1", None).unwrap();
    assert_eq!(h.e.insert_unique(a, b"1", b"other", None), INSERTED);
    let lock = |h: &mut H, t, view| h.e.lock_current(t, view, b"1", Update);
    assert_eq!(lock(&mut h, b, vb), Ok(Step::Wait(a)));
    assert_eq!(lock(&mut h, c, vc), Ok(Step::Wait(a)));
    h.commit(a);
    assert_eq!(h.woken(), vec![b, c]);
    for (t, view) in [(c, vc), (b, vb)] {
        assert_eq!(lock(&mut h, t, view), Ok(Step::Done(Current::Deleted)));
    }
}

/// Who asks for another row waits for the first no longer, and is in nobody's way there.
#[test]
fn who_asks_for_another_row_leaves_the_first_ones_queue() {
    let mut h = H::hermitage();
    let [a, b, moves, next] = [(); 4].map(|()| h.begin(ReadCommitted));
    let lock = |h: &mut H, t, k: &[u8]| h.lock(t, k, Update, Block);
    let got = Ok(Step::Done(RowLock::Locked));
    assert_eq!(lock(&mut h, a, b"1"), got);
    assert_eq!(lock(&mut h, b, b"2"), got);
    assert_eq!(lock(&mut h, moves, b"1"), Ok(Step::Wait(a)));
    assert_eq!(lock(&mut h, next, b"1"), Ok(Step::Wait(a)));
    assert_eq!(lock(&mut h, moves, b"2"), Ok(Step::Wait(b)));
    h.e.rollback(a).unwrap();
    assert_eq!(h.woken(), vec![next]);
    assert_eq!(lock(&mut h, next, b"1"), got);
    h.e.rollback(b).unwrap();
    assert_eq!(h.woken(), vec![moves]);
}

/// One that gets another row than it waited for lets on whoever it was in the way of.
#[test]
fn who_gets_another_row_wakes_those_behind_it_at_the_first() {
    let mut h = H::hermitage();
    let [a, moves, next] = [(); 3].map(|()| h.begin(ReadCommitted));
    let got = Ok(Step::Done(RowLock::Locked));
    assert_eq!(h.lock(a, b"1", Share, Block), got);
    assert_eq!(h.lock(moves, b"1", Update, Block), Ok(Step::Wait(a)));
    // A share lock that waits for its turn.
    h.lock(next, b"1", Update, Block).unwrap();
    assert_eq!(h.lock(next, b"1", Share, Block), Ok(Step::Wait(moves)));
    assert!(h.woken().is_empty());
    assert_eq!(h.lock(moves, b"2", Update, Block), got);
    assert_eq!(h.woken(), vec![next]);
    assert_eq!(h.lock(next, b"1", Share, Block), got);
}

/// One that commits or prepares without what it waited for is in nobody's way there.
#[test]
fn who_ends_leaves_the_queue_it_stood_in() {
    for prepares in [false, true] {
        for writes in [false, true] {
            let mut h = H::hermitage();
            let [a, ends, next] = [(); 3].map(|()| h.begin(ReadCommitted));
            let got = Ok(Step::Done(RowLock::Locked));
            assert_eq!(h.lock(a, b"1", Update, Block), got);
            if writes {
                h.write(ends, b"2", b"2");
            }
            assert_eq!(h.lock(ends, b"1", Update, Block), Ok(Step::Wait(a)));
            assert_eq!(h.lock(next, b"1", Update, Block), Ok(Step::Wait(a)));
            if prepares {
                let own = Branch {
                    group: 1,
                    term: 1,
                    id: ends,
                };
                let parts = TxnParts {
                    branch: own,
                    decider: own,
                    others: Vec::new(),
                };
                h.e.prepare(ends, parts, |_| {}).unwrap();
            } else {
                h.commit(ends);
            }
            h.e.rollback(a).unwrap();
            assert_eq!(h.woken(), vec![next], "{prepares} {writes}");
            assert_eq!(h.lock(next, b"1", Update, Block), got);
        }
    }
}
