//! `FOR KEY SHARE`, which a foreign key check takes: it asks for the row's keys alone, so an
//! update that leaves them alone is no change to it.

mod common;

use common::H;
use pscale_txn::Isolation::{ReadCommitted, RepeatableRead, Serializable};
use pscale_txn::LockMode::{KeyShare, NoKeyUpdate, Update};
use pscale_txn::WaitPolicy::{Block, NoWait, SkipLocked};
use pscale_txn::{Current, RowLock, Step, TxnError, TxnId};

const SAME: Result<Step<Current>, TxnError> = Ok(Step::Done(Current::Same));

#[test]
fn a_change_fails_above_read_committed_unless_only_the_key_is_asked_for() {
    for iso in [RepeatableRead, Serializable] {
        let mut h = H::hermitage();
        let t = h.begin(iso);
        let view = h.e.view(t).unwrap();
        h.setup(&[(b"1", b"11")]);

        let same = Ok(Step::Done(Current::Same));
        assert_eq!(h.e.lock_current(t, view, b"1", KeyShare), same);
        // At once, though another holds the row now.
        let other = h.begin(ReadCommitted);
        let theirs = h.e.view(other).unwrap();
        assert_eq!(h.e.lock_current(other, theirs, b"1", NoKeyUpdate), same);
        assert_eq!(
            h.e.lock_current(t, view, b"1", NoKeyUpdate),
            Err(TxnError::SerializationFailure)
        );
        // A key that is gone is a change to whoever asks for it.
        let t = h.begin(iso);
        let view = h.e.view(t).unwrap();
        let d = h.begin(ReadCommitted);
        h.try_write(d, b"2", None).unwrap();
        h.commit(d);
        assert_eq!(
            h.e.lock_current(t, view, b"2", KeyShare),
            Err(TxnError::ConcurrentDelete)
        );
    }
}

/// `UPDATE t SET other_key = v WHERE id = k`, another unique column of the row.
fn rekey(h: &mut H, t: TxnId, k: &[u8], v: &[u8]) {
    assert_eq!(h.e.write(t, k, Some(v), true), Ok(Step::Done(())));
    h.e.note_move(t, k, k).unwrap();
}

#[test]
fn a_change_of_another_unique_column_is_one_of_the_key() {
    for iso in [ReadCommitted, RepeatableRead, Serializable] {
        let mut h = H::hermitage();
        let t = h.begin(iso);
        let view = h.e.view(t).unwrap();
        h.setup(&[(b"1", b"11")]);
        let u = h.begin(ReadCommitted);
        rekey(&mut h, u, b"1", b"12");
        // Not yet committed, it is waited for.
        assert_eq!(h.e.lock_current(t, view, b"1", KeyShare), Ok(Step::Wait(u)));
        h.commit(u);
        h.setup(&[(b"1", b"13")]);
        let expect = match iso {
            ReadCommitted => Ok(Step::Done(Current::Changed(Box::from(&b"1"[..])))),
            _ => Err(TxnError::SerializationFailure),
        };
        assert_eq!(h.e.lock_current(t, view, b"1", KeyShare), expect, "{iso:?}");
        // Who saw the last change of the key has seen them all.
        let late = h.begin(iso);
        let view = h.e.view(late).unwrap();
        h.setup(&[(b"1", b"14")]);
        assert_eq!(h.e.lock_current(late, view, b"1", KeyShare), SAME);
    }
}

#[test]
fn a_key_that_left_and_came_back_has_changed() {
    let mut h = H::hermitage();
    let t = h.begin(RepeatableRead);
    let view = h.e.view(t).unwrap();
    let u = h.begin(ReadCommitted);
    for (old, new) in [(b"1", b"9"), (b"9", b"1")] {
        h.try_write(u, old, None).unwrap();
        let insert = h.e.insert_unique(u, new, b"10", None);
        assert!(matches!(insert, Ok(Step::Done(_))));
        h.e.note_move(u, old, new).unwrap();
    }
    h.commit(u);
    assert_eq!(
        h.e.lock_current(t, view, b"1", KeyShare),
        Err(TxnError::SerializationFailure)
    );
}

#[test]
fn a_committed_change_comes_before_the_holder_in_the_way() {
    // At READ COMMITTED: the row is gone, whoever holds the key now.
    let mut h = H::hermitage();
    let t = h.begin(ReadCommitted);
    let view = h.e.view(t).unwrap();
    let d = h.begin(ReadCommitted);
    h.try_write(d, b"1", None).unwrap();
    h.commit(d);
    let u = h.begin(ReadCommitted);
    h.try_write(u, b"1", Some(b"born")).unwrap();
    assert_eq!(
        h.e.lock_current(t, view, b"1", Update),
        Ok(Step::Done(Current::Deleted))
    );
    for policy in [NoWait, Block] {
        assert_eq!(
            h.e.lock_row(t, b"1", Update, policy),
            Ok(Step::Done(RowLock::Deleted))
        );
    }
}

#[test]
fn a_lock_without_a_view_tells_changes_of_the_key_from_others() {
    let locked = Ok(Step::Done(RowLock::Locked));
    for policy in [Block, NoWait, SkipLocked] {
        let mut h = H::hermitage();
        let [rc, rr] = [ReadCommitted, RepeatableRead].map(|iso| h.begin(iso));
        for t in [rc, rr] {
            h.read(t, b"1");
        }
        h.setup(&[(b"1", b"11")]);
        assert_eq!(h.e.lock_row(rr, b"1", KeyShare, policy), locked);
        assert_eq!(h.e.lock_row(rc, b"1", KeyShare, policy), locked);

        // A change that is committed fails NOWAIT as what it is, not for its lock.
        let u = h.begin(ReadCommitted);
        assert_eq!(h.e.lock_row(u, b"1", NoKeyUpdate, policy), locked);
        assert_eq!(
            h.e.lock_row(rr, b"1", NoKeyUpdate, policy),
            Err(TxnError::SerializationFailure)
        );
    }
}

#[test]
fn a_key_share_lock_without_a_view_finds_a_row_deleted_since_its_snapshot() {
    for policy in [Block, NoWait, SkipLocked] {
        let mut h = H::hermitage();
        let [rc, rr] = [ReadCommitted, RepeatableRead].map(|iso| h.begin(iso));
        for t in [rc, rr] {
            h.read(t, b"2");
        }
        let d = h.begin(ReadCommitted);
        h.try_write(d, b"2", None).unwrap();
        h.commit(d);
        assert_eq!(
            h.e.lock_row(rc, b"2", KeyShare, policy),
            Ok(Step::Done(RowLock::Deleted))
        );
        assert_eq!(
            h.e.lock_row(rr, b"2", KeyShare, policy),
            Err(TxnError::SerializationFailure)
        );
    }
}
