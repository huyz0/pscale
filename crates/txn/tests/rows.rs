//! The unique insert at each level, and following a row that changed since the view. Each
//! outcome is what Postgres 17 gives for the SQL named beside it.

mod common;

use common::{H, LEVELS};
use pscale_txn::Isolation::{ReadCommitted, RepeatableRead, Serializable};
use pscale_txn::LockMode::{KeyShare, NoKeyUpdate, Update};
use pscale_txn::WaitPolicy::Block;
use pscale_txn::{Current, Insert, Settings, Step, TxnError, TxnId, View};

const INSERTED: Result<Step<Insert>, TxnError> = Ok(Step::Done(Insert::Inserted));
const EXISTS: Result<Step<Insert>, TxnError> = Ok(Step::Done(Insert::Exists));

fn changed(key: &[u8]) -> Result<Step<Current>, TxnError> {
    Ok(Step::Done(Current::Changed(Box::from(key))))
}

/// `UPDATE t SET id = new WHERE id = old`, keeping the value.
fn mv(h: &mut H, t: TxnId, old: &[u8], new: &[u8]) {
    let v = h.read(t, old).expect("a row to move");
    assert_eq!(h.e.write(t, old, None, true), Ok(Step::Done(())));
    assert_eq!(h.e.insert_unique(t, new, v.as_bytes()), INSERTED);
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
        assert_eq!(h.e.insert_unique(t, b"3", b"x"), EXISTS, "{iso:?}");
        assert_eq!(h.e.insert_unique(t, b"2", b"new"), INSERTED, "{iso:?}");
        assert_eq!(h.e.insert_unique(t, b"2", b"again"), EXISTS, "own row");
        h.try_write(t, b"2", None).unwrap();
        assert_eq!(h.e.insert_unique(t, b"2", b"third"), INSERTED);
        h.commit(t);
    }
}

#[test]
fn an_insert_waits_for_an_uncommitted_one() {
    for iso in LEVELS {
        for commit in [true, false] {
            let mut h = H::hermitage();
            let [a, b] = [(); 2].map(|()| h.begin(iso));
            assert_eq!(h.e.insert_unique(a, b"3", b"a"), INSERTED);
            assert_eq!(h.e.insert_unique(b, b"3", b"b"), Ok(Step::Wait(a)));
            if commit {
                h.commit(a);
            } else {
                h.e.rollback(a).unwrap();
            }
            assert_eq!(h.woken(), vec![b]);
            let want = if commit { EXISTS } else { INSERTED };
            assert_eq!(h.e.insert_unique(b, b"3", b"b"), want, "{iso:?}");
        }
    }
}

#[test]
fn an_insert_waits_for_an_uncommitted_delete_but_not_for_a_locker() {
    let mut h = H::hermitage();
    let [a, b] = [(); 2].map(|()| h.begin(ReadCommitted));
    h.lock(a, b"1", Update, Block).unwrap();
    h.try_write(a, b"2", None).unwrap();
    assert_eq!(h.e.insert_unique(b, b"1", b"x"), EXISTS, "FOR UPDATE");
    assert_eq!(h.e.insert_unique(b, b"2", b"x"), Ok(Step::Wait(a)));
    h.commit(a);
    assert_eq!(h.e.insert_unique(b, b"2", b"x"), INSERTED);
}

#[test]
fn serializable_reports_the_cycle_before_the_duplicate() {
    // Postgres's read-write-unique isolation spec: both read the key, both insert it.
    let mut h = H::hermitage();
    let [a, b] = [(); 2].map(|()| h.begin(Serializable));
    assert_eq!(h.read(a, b"3"), None);
    assert_eq!(h.read(b, b"3"), None);
    assert_eq!(h.e.insert_unique(a, b"3", b"a"), INSERTED);
    assert_eq!(h.e.insert_unique(b, b"3", b"b"), Ok(Step::Wait(a)));
    h.commit(a);
    assert_eq!(
        h.e.insert_unique(b, b"3", b"b"),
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
    assert_eq!(h.e.read_latest(t).unwrap().get(b"1"), Some(&b"11"[..]));
}

#[test]
fn any_change_fails_above_read_committed() {
    for iso in [RepeatableRead, Serializable] {
        let mut h = H::hermitage();
        let t = h.begin(iso);
        let view = h.e.view(t).unwrap();
        h.setup(&[(b"1", b"11")]);
        assert_eq!(
            h.e.lock_current(t, view, b"1", KeyShare),
            Err(TxnError::SerializationFailure)
        );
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
    assert_eq!(h.e.read_latest(t).unwrap().get(b"1"), Some(&b"20"[..]));
    h.commit(t);
    assert_eq!(h.e.moved_bytes(), 0, "no open view needs them");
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
