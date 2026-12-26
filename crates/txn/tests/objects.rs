//! Object locks, derived writes, views and reads past the snapshot: what DDL and portals stand on.

mod common;

use std::ops::{Bound, ControlFlow};

use common::H;
use pscale_clock::Timestamp;
use pscale_txn::Isolation::{ReadCommitted, RepeatableRead, Serializable};
use pscale_txn::LockMode::{NoKeyUpdate, Share, Update};
use pscale_txn::{Memory, Settings, Step, TxnError, TxnId, View};

const DONE: Result<Step<()>, TxnError> = Ok(Step::Done(()));

fn latest(h: &mut H, t: TxnId) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut rows = Vec::new();
    h.e.scan_latest(t, Bound::Unbounded, Bound::Unbounded, |k, v| {
        rows.push((k.to_vec(), v.to_vec()));
        ControlFlow::Continue(())
    })
    .unwrap();
    rows
}

fn at(h: &mut H, t: TxnId, view: View) -> String {
    let mut out = String::new();
    let step =
        h.e.scan_at(t, view, Bound::Unbounded, Bound::Unbounded, |k, v| {
            out += &format!("{}={} ", k.escape_ascii(), v.escape_ascii());
            ControlFlow::Continue(())
        });
    assert_eq!(step, Ok(Step::Done(Memory::Has(()))));
    out
}

#[test]
fn a_writer_after_a_waiting_ddl_waits_behind_it() {
    let mut h = H::hermitage();
    let [w1, ddl, w2] = [(); 3].map(|()| h.begin(ReadCommitted));
    assert_eq!(h.e.lock_object(w1, b"t", Share), DONE);
    assert_eq!(h.e.lock_object(ddl, b"t", NoKeyUpdate), Ok(Step::Wait(w1)));
    assert_eq!(
        h.e.lock_object(w2, b"t", Share),
        Ok(Step::Wait(ddl)),
        "a stream of writers cannot starve DDL"
    );
    assert_eq!(h.e.lock_object(w1, b"t", Share), DONE, "already held");
    h.commit(w1);
    assert_eq!(h.woken(), vec![ddl], "whom the DDL keeps waiting sleeps on");
    assert_eq!(
        h.e.lock_object(w2, b"t", Share),
        Ok(Step::Wait(ddl)),
        "asking again, it still may not pass"
    );
    assert_eq!(h.e.lock_object(ddl, b"t", NoKeyUpdate), DONE);
    assert!(h.woken().is_empty(), "a grant frees nobody behind it");
    h.commit(ddl);
    assert_eq!(h.woken(), vec![w2]);
    assert_eq!(h.e.lock_object(w2, b"t", Share), DONE);
}

#[test]
fn a_holder_passes_the_queue_that_waits_for_it() {
    // Postgres's ProcSleep: T1 wrote the table, T2's DDL waits, T1's own DDL goes ahead.
    let mut h = H::hermitage();
    let [t1, t2] = [(); 2].map(|()| h.begin(ReadCommitted));
    h.e.lock_object(t1, b"t", Share).unwrap();
    assert_eq!(h.e.lock_object(t2, b"t", Update), Ok(Step::Wait(t1)));
    assert_eq!(h.e.lock_object(t1, b"t", Update), DONE);
}

/// What a definition of a table in several groups asks for, which may not keep one waiting that it waits for.
#[test]
fn one_that_stands_aside_keeps_nobody_waiting() {
    let mut h = H::hermitage();
    let [w1, ddl, w2] = [(); 3].map(|()| h.begin(ReadCommitted));
    assert_eq!(h.e.lock_object(w1, b"t", Share), DONE);
    assert_eq!(h.e.try_lock_object(ddl, b"t", Update), Ok(false));
    let aside = |h: &mut H| h.e.lock_object_as((ddl, true), b"t", Update);
    assert_eq!(aside(&mut h), Ok(Step::Wait(w1)));
    assert_eq!(h.e.try_lock_object(w2, b"t", Share), Ok(true));
    h.commit(w1);
    assert!(h.woken().is_empty());
    assert_eq!(aside(&mut h), Ok(Step::Wait(w2)));
    // In line now, and back: the last word counts.
    let w3 = h.begin(ReadCommitted);
    assert_eq!(h.e.lock_object(ddl, b"t", Update), Ok(Step::Wait(w2)));
    assert_eq!(h.e.try_lock_object(w3, b"t", Share), Ok(false));
    assert_eq!(aside(&mut h), Ok(Step::Wait(w2)));
    assert_eq!(h.e.try_lock_object(w3, b"t", Share), Ok(true));
    h.commit(w2);
    h.commit(w3);
    assert_eq!(h.woken(), vec![ddl]);
    assert_eq!(aside(&mut h), DONE);
    // It is found where it waits for one that waits for it.
    let [a, b] = [(); 2].map(|()| h.begin(ReadCommitted));
    assert_eq!(h.e.lock_object(a, b"u", Update), DONE);
    assert_eq!(h.e.lock_object(b, b"v", Update), DONE);
    let wait = h.e.lock_object_as((a, true), b"v", Share);
    assert_eq!(wait, Ok(Step::Wait(b)));
    assert_eq!(h.e.lock_object(b, b"u", Share), Ok(Step::Wait(a)));
    assert_eq!(h.e.check_deadlock(a), Err(TxnError::Deadlock));
}

#[test]
fn a_waiter_that_gives_up_lets_those_behind_it_go() {
    let mut h = H::hermitage();
    let [w1, ddl, w2] = [(); 3].map(|()| h.begin(ReadCommitted));
    h.e.lock_object(w1, b"t", Share).unwrap();
    h.e.lock_object(ddl, b"t", Update).unwrap();
    h.e.lock_object(w2, b"t", Share).unwrap();
    h.e.fail_statement(ddl);
    assert_eq!(h.woken(), vec![w2]);
    assert_eq!(h.e.lock_object(w2, b"t", Share), DONE);
    assert_eq!(h.try_read(ddl, b"1"), Err(TxnError::InFailedTransaction));
    h.e.rollback(ddl).unwrap();
    h.e.fail_statement(ddl);
}

#[test]
fn the_deadlock_check_follows_the_queue() {
    // w2 waits behind the queued DDL; the DDL waits for w1; w1 waits for a row w2 holds.
    let mut h = H::hermitage();
    let [w1, ddl, w2] = [(); 3].map(|()| h.begin(ReadCommitted));
    h.write(w2, b"1", b"x");
    h.e.lock_object(w1, b"t", Share).unwrap();
    h.e.lock_object(ddl, b"t", Update).unwrap();
    assert_eq!(h.e.lock_object(w2, b"t", Share), Ok(Step::Wait(ddl)));
    assert_eq!(h.e.check_deadlock(w2), Ok(()));
    assert_eq!(h.try_write(w1, b"1", Some(b"y")), Ok(Step::Wait(w2)));
    assert_eq!(h.e.check_deadlock(w1), Err(TxnError::Deadlock));
}

#[test]
fn an_object_lock_ignores_the_snapshot() {
    for iso in [RepeatableRead, Serializable] {
        let mut h = H::hermitage();
        let t = h.begin(iso);
        assert_eq!(h.read(t, b"1").as_deref(), Some("10"));
        h.setup(&[(b"1", b"11"), (b"i1", b"")]);
        assert_eq!(h.e.lock_object(t, b"1", Update), DONE);
        // The index entry a later commit's backfill wrote is this transaction's to maintain.
        h.e.write_derived(t, b"i1", None).unwrap();
        h.commit(t);
        let r = h.begin(ReadCommitted);
        assert_eq!(h.read(r, b"i1"), None);
    }
}

#[test]
fn unlocked_writes_of_one_key_never_conflict_and_the_last_commit_wins() {
    let mut h = H::hermitage();
    let [a, b] = [(); 2].map(|()| h.begin(RepeatableRead));
    h.e.write_derived(a, b"v", Some(b"a")).unwrap();
    h.e.write_derived(b, b"v", Some(b"b")).unwrap();
    h.commit(b);
    let newest = |h: &H| h.e.newest_version(b"v").has().unwrap();
    let first = newest(&h);
    h.commit(a);
    assert!(
        newest(&h) > first && first > Timestamp::ZERO,
        "the version is the commit's timestamp"
    );
    let r = h.begin(ReadCommitted);
    assert_eq!(h.read(r, b"v").as_deref(), Some("a"));
    assert_eq!(h.e.newest_version(b"none"), Memory::Has(Timestamp::ZERO));
}

#[test]
fn a_derived_write_needs_a_read_write_transaction() {
    let mut h = H::hermitage();
    let mut o = pscale_txn::BeginOptions::new(ReadCommitted);
    o.read_only = true;
    let t = h.begin_opts(o);
    assert_eq!(
        h.e.write_derived(t, b"v", None),
        Err(TxnError::ReadOnlyTransaction)
    );
}

#[test]
fn a_view_sees_neither_later_commits_nor_later_own_writes() {
    let mut h = H::hermitage();
    let t = h.begin(ReadCommitted);
    h.write(t, b"1", b"mine");
    let view = h.e.view(t).unwrap();
    h.write(t, b"1", b"later");
    h.write(t, b"0", b"new");
    assert_eq!(h.try_write(t, b"2", None), DONE);
    h.setup(&[(b"3", b"30")]);
    h.e.statement(t).unwrap();
    assert_eq!(at(&mut h, t, view), "1=mine 2=20 ");
    assert_eq!(
        h.e.read_at(t, view, b"2"),
        Ok(Step::Done(Memory::Has(Some(&b"20"[..]))))
    );
    assert_eq!(
        h.e.read_at(t, view, b"0"),
        Ok(Step::Done(Memory::Has(None)))
    );
    let now = h.e.view(t).unwrap();
    assert!(now.ts() > view.ts());
    assert_eq!(at(&mut h, t, now), "0=new 1=later 3=30 ");
}

#[test]
fn the_oldest_view_counts_open_and_pinned_ones() {
    let mut h = H::hermitage();
    assert_eq!(h.e.oldest_view(), None);
    let t = h.begin(ReadCommitted);
    let old = h.e.view(t).unwrap();
    h.e.pin(old);
    h.e.pin(old);
    h.e.statement(t).unwrap();
    h.setup(&[(b"1", b"11")]);
    let new = h.e.view(t).unwrap();
    assert_eq!(h.e.oldest_view(), Some(old.ts()));
    h.e.unpin(old);
    assert_eq!(h.e.oldest_view(), Some(old.ts()));
    h.e.unpin(old);
    assert_eq!(h.e.oldest_view(), Some(new.ts()));
    h.e.unpin(old);
    h.commit(t);
    assert_eq!(h.e.oldest_view(), None);
}

#[test]
fn the_latest_scan_sees_past_the_snapshot_and_own_writes() {
    let mut h = H::hermitage();
    let t = h.begin(RepeatableRead);
    assert_eq!(h.read(t, b"1").as_deref(), Some("10"));
    h.setup(&[(b"1", b"11"), (b"3", b"30")]);
    h.write(t, b"2", b"own");
    let want: Vec<(Vec<u8>, Vec<u8>)> = [(b"1", &b"11"[..]), (b"2", b"own"), (b"3", b"30")]
        .map(|(k, v)| (k.to_vec(), v.to_vec()))
        .to_vec();
    assert_eq!(latest(&mut h, t), want);
}

#[test]
fn the_version_at_a_view_waits_for_a_commit_below_it() {
    let mut h = H::hermitage();
    let ddl = h.begin(ReadCommitted);
    h.e.write_derived(ddl, b"v", Some(b"")).unwrap();
    let before = h.begin(ReadCommitted);
    let old = h.e.view(before).unwrap();
    let mut log = common::VecLog::default();
    h.e.commit(ddl, &mut log).unwrap();
    let after = h.begin(ReadCommitted);
    let new = h.e.view(after).unwrap();
    assert_eq!(
        h.e.shared_version(before, old, b"v"),
        Some(Memory::Has(Timestamp::ZERO))
    );
    assert_eq!(h.e.shared_version(after, new, b"v"), None, "it must wait");
    assert_eq!(h.e.shared_version(ddl, new, b"v"), None, "it committed");
    assert_eq!(
        h.e.version_at(before, old, b"v"),
        Ok(Step::Done(Memory::Has(Timestamp::ZERO)))
    );
    assert_eq!(h.e.version_at(after, new, b"v"), Ok(Step::Wait(ddl)));
    h.e.on_durable(ddl);
    assert_eq!(h.woken(), vec![after]);
    let ts = log.0[0].commit_ts;
    assert_eq!(h.e.shared_version(after, new, b"v"), Some(Memory::Has(ts)));
    assert_eq!(
        h.e.version_at(after, new, b"v"),
        Ok(Step::Done(Memory::Has(ts)))
    );
}

#[test]
fn a_scan_waits_only_for_a_commit_inside_its_range() {
    let mut h = H::with(Settings::default());
    let early = h.begin(RepeatableRead);
    assert_eq!(h.read(early, b"b"), None);
    let w = h.begin(ReadCommitted);
    h.write(w, b"b", b"1");
    h.write(w, b"d", b"2");
    h.e.commit(w, &mut common::VecLog::default()).unwrap();
    let late = h.begin(ReadCommitted);
    let k = |s: &'static str| s.as_bytes();
    let (inc, exc) = (Bound::Included::<&[u8]>, Bound::Excluded::<&[u8]>);
    let mut waits = |t, lo, hi| {
        h.e.scan(t, lo, hi, |_, _| ControlFlow::Continue(()))
            .unwrap()
            == Step::Wait(w)
    };
    for (lo, hi) in [
        (inc(k("b")), exc(k("c"))),
        (exc(k("b")), inc(k("d"))),
        (inc(k("d")), Bound::Unbounded),
        (Bound::Unbounded, inc(k("b"))),
    ] {
        assert!(waits(late, lo, hi), "{lo:?} {hi:?}");
        assert!(!waits(early, lo, hi), "its snapshot is older");
    }
    for (lo, hi) in [
        (exc(k("b")), exc(k("d"))),
        (inc(k("c")), exc(k("d"))),
        (exc(k("d")), Bound::Unbounded),
        (Bound::Unbounded, exc(k("b"))),
        (inc(k("d")), exc(k("b"))),
    ] {
        assert!(!waits(late, lo, hi), "{lo:?} {hi:?}");
    }
}
