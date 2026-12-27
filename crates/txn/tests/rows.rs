//! The unique insert at each level, and following a row that changed since the view. Each
//! outcome is what Postgres 17 gives for the SQL named beside it.

mod common;

use std::ops::Bound;

use common::{H, LEVELS};
use pscale_txn::Isolation::{ReadCommitted, RepeatableRead, Serializable};
use pscale_txn::LockMode::{NoKeyUpdate, Update};
use pscale_txn::WaitPolicy::Block;
use pscale_txn::{Current, Insert, Memory, Settings, Step, TxnError, TxnId, View};

const INSERTED: Result<Step<Memory<Insert>>, TxnError> =
    Ok(Step::Done(Memory::Has(Insert::Inserted)));
const EXISTS: Result<Step<Memory<Insert>>, TxnError> = Ok(Step::Done(Memory::Has(Insert::Exists)));

fn changed(key: &[u8]) -> Result<Step<Current>, TxnError> {
    Ok(Step::Done(Current::Changed(Box::from(key))))
}

/// `UPDATE t SET id = new WHERE id = old`, keeping the value.
fn mv(h: &mut H, t: TxnId, old: &[u8], new: &[u8]) {
    let v = h.read(t, old).expect("a row to move");
    assert_eq!(h.e.write(t, old, None, true), Ok(Step::Done(())));
    assert_eq!(h.e.insert_unique(t, new, v.as_bytes(), None), INSERTED);
    h.e.note_move(t, old, new).unwrap();
}

/// A reader's view of rows "1", "2", "3", taken before what the test commits next.
fn waiter() -> (H, TxnId, View) {
    let mut h = H::hermitage();
    h.setup(&[(b"3", b"30")]);
    let t = h.begin(ReadCommitted);
    let view = h.e.view(t).unwrap();
    (h, t, view)
}

#[test]
fn a_live_key_exists_and_a_deleted_one_is_free_at_every_level() {
    for iso in LEVELS {
        let mut h = H::hermitage();
        let t = h.begin(iso);
        assert_eq!(h.read(t, b"1").as_deref(), Some("10"));
        // Both committed after t's snapshot: Postgres still answers from the newest version.
        h.setup(&[(b"3", b"30")]);
        let d = h.begin(ReadCommitted);
        h.try_write(d, b"2", None).unwrap();
        h.commit(d);
        assert_eq!(h.e.insert_unique(t, b"3", b"x", None), EXISTS, "{iso:?}");
        assert_eq!(
            h.e.insert_unique(t, b"2", b"new", None),
            INSERTED,
            "{iso:?}"
        );
        assert_eq!(
            h.e.insert_unique(t, b"2", b"again", None),
            EXISTS,
            "own row"
        );
        h.try_write(t, b"2", None).unwrap();
        assert_eq!(h.e.insert_unique(t, b"2", b"third", None), INSERTED);
        h.commit(t);
    }
}

#[test]
fn an_insert_waits_for_an_uncommitted_one() {
    for iso in LEVELS {
        for commit in [true, false] {
            let mut h = H::hermitage();
            let [a, b] = [(); 2].map(|()| h.begin(iso));
            assert_eq!(h.e.insert_unique(a, b"3", b"a", None), INSERTED);
            assert_eq!(h.e.insert_unique(b, b"3", b"b", None), Ok(Step::Wait(a)));
            if commit {
                h.commit(a);
            } else {
                h.e.rollback(a).unwrap();
            }
            assert_eq!(h.woken(), vec![b]);
            let want = if commit { EXISTS } else { INSERTED };
            assert_eq!(h.e.insert_unique(b, b"3", b"b", None), want, "{iso:?}");
        }
    }
}

#[test]
fn an_insert_waits_for_an_uncommitted_delete_but_not_for_a_locker() {
    let mut h = H::hermitage();
    let [a, b] = [(); 2].map(|()| h.begin(ReadCommitted));
    h.lock(a, b"1", Update, Block).unwrap();
    h.try_write(a, b"2", None).unwrap();
    assert_eq!(h.e.insert_unique(b, b"1", b"x", None), EXISTS, "FOR UPDATE");
    assert_eq!(h.e.insert_unique(b, b"2", b"x", None), Ok(Step::Wait(a)));
    h.commit(a);
    assert_eq!(h.e.insert_unique(b, b"2", b"x", None), INSERTED);
}

#[test]
fn serializable_reports_the_cycle_before_the_duplicate() {
    // Postgres's read-write-unique isolation spec: both read the key, both insert it.
    let mut h = H::hermitage();
    let [a, b] = [(); 2].map(|()| h.begin(Serializable));
    assert_eq!(h.read(a, b"3"), None);
    assert_eq!(h.read(b, b"3"), None);
    assert_eq!(h.e.insert_unique(a, b"3", b"a", None), INSERTED);
    assert_eq!(h.e.insert_unique(b, b"3", b"b", None), Ok(Step::Wait(a)));
    h.commit(a);
    assert_eq!(
        h.e.insert_unique(b, b"3", b"b", None),
        Err(TxnError::SerializationFailure)
    );
}

#[test]
fn an_unchanged_row_locks_where_it_is() {
    for iso in LEVELS {
        let mut h = H::hermitage();
        let t = h.begin(iso);
        let view = h.e.view(t).unwrap();
        let same = Ok(Step::Done(Current::Same));
        assert_eq!(h.e.lock_current(t, view, b"1", NoKeyUpdate), same);
        h.write(t, b"1", b"x");
        let own = Ok(Step::Done(Current::SelfModified));
        assert_eq!(
            h.e.lock_current(t, view, b"1", Update),
            own,
            "after the view"
        );
        let view = h.e.view(t).unwrap();
        assert_eq!(h.e.lock_current(t, view, b"1", Update), same, "own row");
        let u = h.begin(ReadCommitted);
        assert_eq!(h.try_write(u, b"1", None), Ok(Step::Wait(t)));
    }
}

#[test]
fn an_updated_row_is_waited_for_and_changed() {
    let (mut h, t, view) = waiter();
    let w = h.begin(ReadCommitted);
    h.write(w, b"1", b"11");
    assert_eq!(
        h.e.lock_current(t, view, b"1", NoKeyUpdate),
        Ok(Step::Wait(w))
    );
    h.commit(w);
    assert_eq!(h.woken(), vec![t]);
    assert_eq!(h.e.lock_current(t, view, b"1", NoKeyUpdate), changed(b"1"));
    assert_eq!(
        h.e.read_latest(t).unwrap().get(b"1"),
        Memory::Has(Some(&b"11"[..]))
    );
}

#[test]
fn a_deleted_row_and_a_moved_one_fail_by_their_names() {
    for error in [TxnError::ConcurrentDelete, TxnError::SerializationFailure] {
        let mut h = H::hermitage();
        let t = h.begin(RepeatableRead);
        let view = h.e.view(t).unwrap();
        let u = h.begin(ReadCommitted);
        if error == TxnError::ConcurrentDelete {
            h.try_write(u, b"1", None).unwrap();
        } else {
            mv(&mut h, u, b"1", b"9");
        }
        h.commit(u);
        let got = h.e.lock_current(t, view, b"1", NoKeyUpdate);
        assert_eq!(got, Err(error));
        assert_eq!(error.sqlstate(), "40001");
    }
}

#[test]
fn a_deleted_row_stays_deleted_when_its_key_lives_again() {
    // DELETE id 1, then INSERT id 1 in another transaction: Postgres's waiter skips the row.
    let (mut h, t, view) = waiter();
    let d = h.begin(ReadCommitted);
    h.try_write(d, b"1", None).unwrap();
    h.commit(d);
    h.setup(&[(b"1", b"new")]);
    let got = h.e.lock_current(t, view, b"1", NoKeyUpdate);
    assert_eq!(got, Ok(Step::Done(Current::Deleted)));
}

#[test]
fn a_moved_row_is_followed_past_a_neighbour_that_took_its_key() {
    // UPDATE t SET id = id - 1 over 1, 2, 3: the waiter of id 2 must find id 1, not old row 3.
    let (mut h, t, view) = waiter();
    let u = h.begin(ReadCommitted);
    for (old, new) in [(b"1", b"0"), (b"2", b"1"), (b"3", b"2")] {
        mv(&mut h, u, old, new);
    }
    assert_eq!(h.e.lock_current(t, view, b"2", Update), Ok(Step::Wait(u)));
    h.commit(u);
    assert!(h.e.moved_bytes() > 0);
    assert_eq!(h.e.lock_current(t, view, b"2", Update), changed(b"1"));
    assert_eq!(
        h.e.read_latest(t).unwrap().get(b"1"),
        Memory::Has(Some(&b"20"[..]))
    );
    h.commit(t);
    assert_eq!(h.e.moved_bytes(), 0, "no open view needs them");
}

#[test]
fn a_row_is_followed_from_a_key_its_own_statement_took() {
    // UPDATE t SET id = id + 1 over 1, 2 after 2 became 7: row 1 is 2 now, and old row 2 is 7.
    for level in LEVELS {
        for gone in [false, true] {
            let mut h = H::hermitage();
            let t = h.begin(level);
            let view = h.e.view(t).unwrap();
            let u = h.begin(ReadCommitted);
            if gone {
                assert_eq!(h.e.write(u, b"2", None, true), Ok(Step::Done(())));
            } else {
                mv(&mut h, u, b"2", b"7");
            }
            h.commit(u);
            assert_eq!(
                h.e.lock_current(t, view, b"1", Update),
                Ok(Step::Done(Current::Same))
            );
            if level != ReadCommitted {
                assert!(h.e.lock_current(t, view, b"2", Update).is_err());
                continue;
            }
            mv(&mut h, t, b"1", b"2");
            let want = if gone {
                Ok(Step::Done(Current::Deleted))
            } else {
                changed(b"7")
            };
            assert_eq!(h.e.lock_current(t, view, b"2", Update), want);
            // Row 1 itself is this statement's own.
            let own = Ok(Step::Done(Current::SelfModified));
            assert_eq!(h.e.lock_current(t, view, b"1", Update), own);
            h.commit(t);
        }
    }
}

#[test]
fn repeated_moves_of_one_key_are_told_apart_by_commit() {
    // 1 moves to 5; a new row 1 comes and moves to 6: a waiter of the first follows it to 5,
    // then to 7 where a third commit moved it.
    let (mut h, t, view) = waiter();
    let step = |h: &mut H, old: &[u8], new: &[u8]| {
        let u = h.begin(ReadCommitted);
        mv(h, u, old, new);
        h.commit(u);
    };
    step(&mut h, b"1", b"5");
    h.setup(&[(b"1", b"new")]);
    let later = h.begin(ReadCommitted);
    let second = h.e.view(later).unwrap();
    step(&mut h, b"1", b"6");
    step(&mut h, b"5", b"7");
    assert_eq!(h.e.lock_current(t, view, b"1", Update), changed(b"7"));
    assert_eq!(h.e.lock_current(later, second, b"1", Update), changed(b"6"));
    h.commit(t);
    assert!(h.e.moved_bytes() > 0, "the later view still needs its move");
    h.commit(later);
    assert_eq!(h.e.moved_bytes(), 0);
}

#[test]
fn moves_within_one_transaction_join_and_a_final_delete_wins() {
    let (mut h, t, view) = waiter();
    let u = h.begin(ReadCommitted);
    mv(&mut h, u, b"1", b"5");
    mv(&mut h, u, b"5", b"6");
    mv(&mut h, u, b"2", b"7");
    h.try_write(u, b"7", None).unwrap();
    mv(&mut h, u, b"3", b"8");
    mv(&mut h, u, b"8", b"3");
    h.commit(u);
    assert_eq!(h.e.lock_current(t, view, b"1", Update), changed(b"6"));
    let deleted = Ok(Step::Done(Current::Deleted));
    assert_eq!(h.e.lock_current(t, view, b"2", Update), deleted);
    assert_eq!(h.e.lock_current(t, view, b"3", Update), changed(b"3"));
}

#[test]
fn a_row_that_went_to_another_partition_is_not_followed() {
    for level in LEVELS {
        for key in [b"1", b"2", b"3"] {
            let mut h = H::hermitage();
            h.setup(&[(b"3", b"30")]);
            let t = h.begin(level);
            let view = h.e.view(t).unwrap();
            let u = h.begin(ReadCommitted);
            let away = |h: &mut H, k: &[u8]| {
                h.try_write(u, k, None).unwrap();
                h.e.note_move(u, k, b"").unwrap();
            };
            // Two rows, one of them after it had another key, and one whose key a new row has then.
            mv(&mut h, u, b"1", b"5");
            away(&mut h, b"5");
            away(&mut h, b"2");
            away(&mut h, b"3");
            let taken = h.e.insert_unique(u, b"3", b"new", None);
            assert_eq!(taken, INSERTED);
            h.commit(u);
            let error = match level {
                ReadCommitted => TxnError::MovedAway,
                _ => TxnError::SerializationFailure,
            };
            assert_eq!(h.e.lock_current(t, view, key, Update), Err(error));
            assert_eq!(error.sqlstate(), "40001");
        }
    }
}

#[test]
fn a_move_rolled_back_to_a_savepoint_is_forgotten() {
    let (mut h, t, view) = waiter();
    let u = h.begin(ReadCommitted);
    mv(&mut h, u, b"2", b"8");
    let s = h.e.savepoint(u).unwrap();
    mv(&mut h, u, b"1", b"5");
    h.e.rollback_to(u, s).unwrap();
    h.commit(u);
    let same = Ok(Step::Done(Current::Same));
    assert_eq!(h.e.lock_current(t, view, b"1", Update), same);
    assert_eq!(h.e.lock_current(t, view, b"2", Update), changed(b"8"));
}

#[test]
fn moves_count_against_the_write_limit() {
    let mut h = H::with(Settings {
        max_write_bytes: 400,
        ..Settings::default()
    });
    let t = h.begin(ReadCommitted);
    let r = (0..9).try_for_each(|_| h.e.note_move(t, b"1", b"2"));
    assert_eq!(r, Err(TxnError::WriteSetTooLarge));
}

#[test]
fn two_rows_that_leave_one_key_in_one_commit_are_told_apart() {
    // UPDATE id 1 to 5; INSERT id 1; UPDATE id 1 to 6, in one transaction.
    let (mut h, t, view) = waiter();
    let u = h.begin(ReadCommitted);
    mv(&mut h, u, b"1", b"5");
    assert_eq!(h.e.insert_unique(u, b"1", b"born", None), INSERTED);
    mv(&mut h, u, b"1", b"6");
    h.commit(u);
    assert_eq!(h.e.lock_current(t, view, b"1", Update), changed(b"5"));
    h.commit(t);
    assert_eq!(h.e.moved_bytes(), 0);
}

#[test]
fn a_row_born_under_a_deleted_one_s_key_is_not_taken_for_it() {
    // DELETE id 1; INSERT id 1. DELETE id 2; UPDATE id 3 to 2, in one transaction.
    let (mut h, t, view) = waiter();
    let u = h.begin(ReadCommitted);
    h.try_write(u, b"1", None).unwrap();
    let sp = h.e.savepoint(u).unwrap();
    assert_eq!(h.e.insert_unique(u, b"1", b"undone", None), INSERTED);
    h.e.rollback_to(u, sp).unwrap();
    assert_eq!(h.e.insert_unique(u, b"1", b"born", None), INSERTED);
    h.try_write(u, b"2", None).unwrap();
    mv(&mut h, u, b"3", b"2");
    h.commit(u);
    let deleted = Ok(Step::Done(Current::Deleted));
    assert_eq!(h.e.lock_current(t, view, b"1", Update), deleted);
    assert_eq!(h.e.lock_current(t, view, b"2", Update), deleted);
    assert_eq!(h.e.lock_current(t, view, b"3", Update), changed(b"2"));
    h.commit(t);
    assert_eq!(h.e.moved_bytes(), 0);
}

#[test]
fn rows_that_take_each_others_keys_are_each_followed() {
    // UPDATE id = id + 1, last row first; then a swap of 1 and 2 by way of 9.
    for (moves, ends) in [
        (["34", "23", "12"], ["2", "3", "4"]),
        (["19", "21", "92"], ["2", "1", "3"]),
    ] {
        let (mut h, t, view) = waiter();
        let u = h.begin(ReadCommitted);
        for m in moves {
            mv(&mut h, u, &m.as_bytes()[..1], &m.as_bytes()[1..]);
        }
        h.commit(u);
        for (from, to) in ["1", "2", "3"].iter().zip(ends) {
            let got = h.e.lock_current(t, view, from.as_bytes(), Update);
            let moved = *from != to;
            let same = Ok(Step::Done(Current::Same));
            assert_eq!(got, if moved { changed(to.as_bytes()) } else { same });
        }
        h.commit(t);
        assert_eq!(h.e.moved_bytes(), 0);
    }
}

#[test]
fn an_insert_rolled_back_to_a_savepoint_leaves_no_charge() {
    let (mut h, ..) = waiter();
    let u = h.begin(ReadCommitted);
    h.try_write(u, b"1", None).unwrap();
    let before = h.e.memory_bytes();
    for _ in 0..3 {
        let sp = h.e.savepoint(u).unwrap();
        assert_eq!(h.e.insert_unique(u, b"1", b"undone", None), INSERTED);
        assert!(h.e.memory_bytes() > before);
        h.e.rollback_to(u, sp).unwrap();
        h.e.release(u, sp).unwrap();
        assert_eq!(h.e.memory_bytes(), before);
    }
}

#[test]
fn a_pinned_view_keeps_the_moves_it_has_not_seen() {
    let (mut h, t, view) = waiter();
    h.e.pin(view);
    h.e.statement(t).unwrap();
    let u = h.begin(ReadCommitted);
    mv(&mut h, u, b"1", b"5");
    h.commit(u);
    assert_eq!(h.e.lock_current(t, view, b"1", Update), changed(b"5"));
    h.commit(t);
    assert!(h.e.moved_bytes() > 0);
    h.e.unpin(view);
    assert_eq!(h.e.moved_bytes(), 0);
}

#[test]
fn a_failed_transaction_holds_no_view() {
    let (mut h, t, _) = waiter();
    let u = h.begin(ReadCommitted);
    mv(&mut h, u, b"1", b"5");
    h.commit(u);
    assert!(h.e.moved_bytes() > 0);
    h.e.fail_statement(t);
    assert_eq!((h.e.moved_bytes(), h.e.oldest_view()), (0, None));
}

/// T2 reads x; T3 writes x and commits; R's snapshot sees T3; T1 deletes the entry "a" and
/// commits; T2 inserts "a" past its snapshot and commits. R then reads x and "a": the cycle
/// T1, T2, T3, R must fail although R's first unseen version of "a" is T1's.
fn unseen_writers(read: impl FnOnce(&mut H, TxnId) -> Result<(), TxnError>) {
    let mut h = H::hermitage();
    h.setup(&[(b"a", b"row x"), (b"x", b"0")]);
    let t2 = h.begin(Serializable);
    h.read(t2, b"x");
    let t3 = h.begin(Serializable);
    h.write(t3, b"x", b"1");
    h.commit(t3);
    let r = h.begin(Serializable);
    h.read(r, b"x");
    let t1 = h.begin(Serializable);
    h.e.write_derived(t1, b"a", None).unwrap();
    h.commit(t1);
    assert_eq!(h.e.insert_unique(t2, b"a", b"row y", None), INSERTED);
    h.commit(t2);
    let got = read(&mut h, r).and_then(|()| h.try_commit(r).map(|_| ()));
    assert_eq!(got, Err(TxnError::SerializationFailure));
}

#[test]
fn serializable_sees_every_unseen_writer_of_a_key() {
    unseen_writers(|h, r| h.try_read(r, b"a").map(|_| ()));
    unseen_writers(|h, r| h.scan(r).map(|_| ()));
}

#[test]
fn a_derived_write_joins_ssi_from_its_first_operation() {
    let mut h = H::hermitage();
    let [a, b] = [(); 2].map(|()| h.begin(Serializable));
    h.read(a, b"1");
    h.e.write_derived(b, b"1", Some(b"b")).unwrap();
    h.read(b, b"2");
    assert_eq!(h.try_write(a, b"2", Some(b"a")), Ok(Step::Done(())));
    let view = h.e.view(b).unwrap();
    h.commit(a);
    assert_eq!(h.e.shared_version(b, view, b"1"), None, "it is to fail");
    assert_eq!(h.try_commit(b), Err(TxnError::SerializationFailure));
}

#[test]
fn a_read_that_ssi_tracks_is_never_made_beside_others() {
    let mut h = H::hermitage();
    let t = h.begin(Serializable);
    let view = h.e.view(t).unwrap();
    assert_eq!(h.e.shared_read(t, view, b"1"), None);
    let all = (Bound::Unbounded, Bound::Unbounded);
    let none = |_: &[u8], _: &[u8]| panic!("a row");
    let scan =
        h.e.shared_scan(t, view, all.0, all.1, none, &mut Vec::new());
    assert_eq!(scan, None);
    assert!(!h.e.is_untracked(t));
}
