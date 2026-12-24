//! What the client of a transaction over groups hears, and what stays behind, in the cases that
//! need one record or one lock at the right moment.

mod groups;
mod three;

use std::time::Duration;

use groups::*;
use pscale_txn::{Branch, LockMode, Message, Say, Stake, WaitPolicy};
use three::*;

/// The database of every key.
const DB: u64 = pscale_txn::SPREAD | 10;

/// Two parts, each with a write of key 1.
fn two(s: &mut Groups) -> [Branch; 2] {
    s.kept = vec![name(1)];
    [s.write(0, name(1), 1, 7), s.write(1, name(1), 1, 7)]
}

/// A lock let go shows the commit as a row does: whoever gets it may look elsewhere next, by a
/// clock that is behind.
#[test]
fn a_part_with_only_a_lock_waits_for_the_clocks_too() {
    for change in [false, true] {
        let mut s = Groups::new(2);
        s.g.iter_mut()
            .for_each(|t| t.pace = Duration::from_millis(1));
        s.kept = vec![name(1)];
        let r = s.rep(0);
        let (id, a) = r.begin_part(name(1), BeginOptions::new(RC)).unwrap();
        let e = r.engine().unwrap();
        let lock = e.lock_row(id, &key(1), LockMode::KeyShare, WaitPolicy::Block);
        assert!(matches!(lock, Ok(Step::Done(_))));
        let b = s.write(1, name(1), 1, 7);
        // Long enough for another leader to come first.
        if change {
            let error = Duration::from_secs(1);
            s.g.iter_mut().for_each(|t| t.error = Some(error));
            s.steps(1);
        }
        assert_eq!(s.commit(0, &[a, b]), Ok(true));
        if change {
            let kept = |s: &mut Groups| {
                let t = &s.g[0].reps;
                t.iter().all(|r| r.kept_outcomes().count() == 1)
            };
            s.until(kept);
            let l = s.leader(0).unwrap();
            s.cut(0, l);
            s.until(|s| s.leader(0).is_some_and(|n| n != l));
        }
        let got = |s: &mut Groups| {
            let e = s.rep(0).engine().unwrap();
            let id = e.begin(BeginOptions::new(RC));
            let r = e.lock_row(id, &key(1), LockMode::Update, WaitPolicy::Block);
            e.rollback(id).unwrap();
            matches!(r, Ok(Step::Done(_)))
        };
        s.until(got);
        let ((ts, _), t) = (s.newest(1, 1).expect("committed"), &s.g[0]);
        let earliest = (t.now + t.ahead).as_nanos() / 1_000;
        let earliest = earliest - t.error.unwrap().as_micros() as u64;
        assert!(earliest > ts.micros(), "{change}: {earliest} {ts:?}");
    }
}

/// Whose client waits only for the clocks is said so before its outcome is in the log, and with its
/// timestamp.
#[test]
fn a_commit_says_until_when_its_client_waits() {
    let mut s = Groups::new(2);
    s.g.iter_mut()
        .for_each(|t| t.pace = Duration::from_millis(1));
    let parts = two(&mut s);
    assert_eq!(s.rep(0).shows(), None);
    assert_eq!(s.commit(0, &parts), Ok(true));
    s.until(|s| s.rep(0).shows().is_some());
    assert_eq!((s.newest(0, 1), s.end(parts[0])), (None, None));
    let ts = s.rep(0).shows();
    s.until(|s| s.end(parts[0]).is_some());
    assert_eq!(s.newest(0, 1).map(|(ts, _)| ts), ts);
}

/// Whom nobody waits for need not be shown at once: not before someone wants what it holds.
#[test]
fn a_commit_that_nobody_waits_for_says_nothing() {
    for lock in [false, true] {
        let mut s = Groups::new(2);
        s.g.iter_mut()
            .for_each(|t| t.pace = Duration::from_millis(1));
        let parts = two(&mut s);
        assert_eq!(s.commit(0, &parts), Ok(true));
        s.until(|s| {
            assert_eq!(s.rep(1).shows(), None);
            s.newest_led(1, 1).is_some()
        });
        let ts = s.newest_led(1, 1).map(|(ts, _)| ts);
        assert_eq!(s.rep(1).shows(), None);
        let e = s.rep(1).engine().unwrap();
        let id = e.begin(BeginOptions::new(RC));
        let waits = match lock {
            true => e
                .lock_row(id, &key(1), LockMode::Update, WaitPolicy::Block)
                .map(|s| matches!(s, Step::Wait(_))),
            false => e.read(id, &key(1)).map(|s| matches!(s, Step::Wait(_))),
        };
        assert_eq!(waits, Ok(true));
        assert_eq!(s.rep(1).shows(), ts);
        s.until(|s| s.rep(1).shows().is_none());
        assert_eq!(s.newest(1, 1).map(|(ts, _)| ts), ts);
    }
}

/// One with many keys is shown in time without a look at who waits for each.
#[test]
fn a_commit_of_many_keys_says_until_when_it_waits() {
    for keys in [8, 9] {
        let mut s = Groups::new(2);
        s.g.iter_mut()
            .for_each(|t| t.pace = Duration::from_millis(1));
        let parts = two(&mut s);
        for k in 2..=keys {
            let e = s.rep(1).engine().unwrap();
            let wrote = e.write(parts[1].id, &key(k), Some(&[7]), true);
            assert!(matches!(wrote, Ok(Step::Done(()))));
        }
        assert_eq!(s.commit(0, &parts), Ok(true));
        s.until(|s| s.newest_led(1, 1).is_some());
        assert_eq!(s.rep(1).shows().is_some(), keys == 9, "{keys}");
        s.step();
        assert_eq!(s.newest(1, 1), s.newest_led(1, 1));
    }
}

/// AC-13: an outcome that the log drops as it is given is given again, wherever it is.
#[test]
fn an_outcome_dropped_as_it_is_submitted_is_submitted_again() {
    for full in 0..2 {
        // Two records close a window: that group's outcome does not alone.
        let mut s = Groups::with_window(2, [100, 90][full]);
        let parts = two(&mut s);
        assert_eq!(s.commit(0, &parts), Ok(true));
        let due = |s: &mut Groups| {
            let decides = |m: &Message| matches!(m.say, Say::Yes(_) | Say::Commit(_));
            let there = |m: &Message| m.to.group == parts[full].group && decides(m);
            let on_its_way = s.wire.iter().any(|(_, m)| there(m));
            on_its_way && s.rep(full).engine().unwrap().in_doubt().count() == 1
        };
        s.until(due);
        // The window has a commit of a database whose key goes before it is sealed.
        let l = s.leader(full).unwrap();
        s.g[full].commit(l, &key(5), 1).unwrap();
        s.g[full].nodes[l].ciphers_mut().revoke(DB);
        s.deliver(full);
        let lost = s.g[full].reps[l].take_failed();
        assert_eq!(
            lost.len(),
            1,
            "the commit, and nothing of the outcome: {lost:?}"
        );
        s.g[full].nodes[l].ciphers_mut().restore(DB);
        s.steps(200);
        assert_eq!(s.end(parts[0]), Some(End::Committed), "group {full}");
        assert_eq!(s.newest(0, 1), s.newest(1, 1));
        assert!(s.newest(0, 1).is_some());
        s.kept.clear();
        s.check_clean(&[1]);
    }
}

/// The request may come twice; the second changes nothing.
#[test]
fn a_commit_asked_for_twice_is_one() {
    for at in 0..12 {
        let mut s = Groups::new(2);
        let parts = two(&mut s);
        assert_eq!(s.commit(0, &parts), Ok(true));
        s.steps(at);
        assert_eq!(s.commit(0, &parts), Err(TxnError::NoSuchTxn));
        s.rep(0).abandon(parts[0], DB, &parts[1..]);
        s.steps(60);
        assert_eq!(s.end(parts[0]), Some(End::Committed), "{at}");
        assert!(s.newest(0, 1).is_some(), "{at}");
        assert_eq!(s.newest(0, 1), s.newest(1, 1), "{at}");
    }
}

/// The client hears once, though the leader is deposed right after its record was dropped.
#[test]
fn a_dropped_prepare_is_told_once() {
    let mut s = Groups::new(2);
    let parts = two(&mut s);
    let l = s.leader(0).unwrap();
    assert_eq!(s.commit(0, &parts), Ok(true));
    let t = &mut s.g[0];
    t.nodes[l].ciphers_mut().revoke(DB);
    let (n, h) = (&mut t.nodes[l], &mut t.hosts[l]);
    n.close_windows(&mut t.reps[l].host(h));
    // It is deposed before it goes on.
    s.cut(0, l);
    let t = &mut s.g[0];
    while t.nodes[l].raft(G).unwrap().role() == Role::Leader {
        t.tick(&[0, 1, 2]);
    }
    assert_eq!(t.reps[l].take_failed().len(), 1);
    assert!(t.reps[l].take_unknown().is_empty());
}

/// What another group refuses with is what the client hears.
#[test]
fn a_refusal_keeps_its_reason() {
    let end = |spoil: fn(&mut Groups, Branch)| {
        let mut s = Groups::new(2);
        let parts = two(&mut s);
        spoil(&mut s, parts[1]);
        assert_eq!(s.commit(0, &parts), Ok(true));
        s.until(|s| s.end(parts[0]).is_some());
        let end = s.end(parts[0]).unwrap();
        s.steps(30);
        assert_eq!((s.newest(0, 1), s.newest(1, 1)), (None, None));
        end
    };
    let unbounded = end(|s, _| s.g[1].error = None);
    assert_eq!(unbounded, End::Aborted(TxnError::ClockUnbounded));
    let failed = end(|s, b| {
        let e = s.rep(1).engine().unwrap();
        let w = e.write(b.id, &key(2), Some(&vec![0; 2 << 20]), false);
        assert_eq!(w, Err(TxnError::RowTooLarge));
    });
    assert_eq!(failed, End::Aborted(TxnError::SerializationFailure));
}

/// The deciding group itself has no bound, and only a lock.
#[test]
fn a_node_without_a_clock_bound_decides_nothing() {
    let mut s = Groups::new(2);
    let r = s.rep(0);
    let (id, a) = r.begin_part(name(1), BeginOptions::new(RC)).unwrap();
    let e = r.engine().unwrap();
    e.lock_object(id, &key(1), LockMode::Share).unwrap();
    let b = s.write(1, name(1), 1, 7);
    s.g[0].error = None;
    s.steps(1);
    assert_eq!(s.commit(0, &[a, b]), Err(TxnError::ClockUnbounded));
    s.g[0].error = s.g[1].error;
    s.steps(5);
    s.check_clean(&[1]);
}

/// `COMMIT` of a failed transaction is a `ROLLBACK`, and of parts that a savepoint undid it is
/// one of the rest.
#[test]
fn failed_and_undone_parts_end_as_in_postgres() {
    let mut s = Groups::new(2);
    let parts = two(&mut s);
    let e = s.rep(0).engine().unwrap();
    let w = e.write(parts[0].id, &key(2), Some(&vec![0; 2 << 20]), false);
    assert_eq!(w, Err(TxnError::RowTooLarge));
    assert_eq!(s.commit(0, &parts), Ok(false));
    s.steps(5);
    s.check_clean(&[1]);

    let a = s.write(0, name(2), 1, 7);
    let r = s.rep(1);
    let (id, b) = r.begin_part(name(2), BeginOptions::new(RC)).unwrap();
    let e = r.engine().unwrap();
    let sp = e.savepoint(id).unwrap();
    e.write(id, &key(1), Some(&[7]), false).unwrap();
    assert_eq!(s.rep(1).takes_part(&b), Ok(Stake::Writes));
    s.rep(1).engine().unwrap().rollback_to(id, sp).unwrap();
    assert_eq!(s.rep(1).takes_part(&b), Ok(Stake::Nothing));
    assert_eq!(s.rep(0).takes_part(&a), Ok(Stake::Writes));
    // Then one group is left: one record.
    assert_eq!(s.commit(0, &[a]), Ok(true));
    s.until(|s| s.end(a).is_some());
    assert_eq!(s.end(a), Some(End::Committed));
    assert_eq!(s.rep(0).kept_outcomes().count(), 0);
}

/// AC-7: with a record of it on its way, or none of its own term yet, a leader says nothing.
#[test]
fn a_leader_is_silent_while_a_record_is_on_its_way() {
    let ts = pscale_clock::Timestamp::from_parts(1, 0);
    let all = [Say::Prepare(0), Say::Status, Say::Inquire, Say::Commit(ts)];
    let mut s = Groups::new(2);
    let parts = two(&mut s);
    // Its window stays open.
    assert_eq!(s.asked(parts[1], Say::Prepare(0)), []);
    for say in all {
        assert_eq!(s.asked(parts[1], say), [], "preparing: {say:?}");
    }
    let prepared = |s: &mut Groups| s.rep(1).engine().unwrap().in_doubt().count() == 1;
    s.until(prepared);
    assert!(matches!(s.asked(parts[1], Say::Status)[..], [Say::Yes(_)]));
    let late = pscale_clock::Timestamp::from_parts(10_000_000, 0);
    assert_eq!(s.asked(parts[1], Say::Commit(late)), []);
    for say in all {
        assert_eq!(
            s.asked(parts[1], say),
            [],
            "its outcome on its way: {say:?}"
        );
    }
    // The one that decides, while it prepares.
    assert_eq!(s.commit(0, &parts), Ok(true));
    for say in all {
        assert_eq!(s.asked(parts[0], say), [], "deciding: {say:?}");
    }
    // A leader that does not serve yet.
    let l = s.leader(1).unwrap();
    s.cut(1, l);
    let others: Vec<usize> = (0..3).filter(|i| *i != l).collect();
    s.until(|s| s.g[1].leader(&others).is_some());
    let n = s.g[1].leader(&others).unwrap();
    assert!(
        s.g[1].reps[n].engine().is_none(),
        "it leads and does not serve"
    );
    let gone = Branch { id: 77, ..parts[1] };
    for say in all {
        assert_eq!(s.asked_of(n, gone, say), [], "before it serves: {say:?}");
    }
}
