//! AC-10: deadlocks over groups, step by step.

mod groups;
mod probes;
mod three;
mod txns;

use groups::*;
use probes::*;
use pscale_txn::{LockMode, Place, Probe};
use three::*;
use txns::*;

/// The database of every key.
const DB: u64 = pscale_txn::SPREAD | 10;

/// `n` transactions in a ring over `n` groups: each holds key 1 of its own and waits for the next's.
/// All look for a deadlock at once, or only the last to wait.
fn ring(n: u64, all: bool) -> (Groups, Txns) {
    let mut s = Groups::new(n);
    let mut txns = Txns::default();
    s.kept = (0..n).map(name).collect();
    for i in 0..n {
        assert!(!txns.write(&mut s, i, i as usize, 1));
    }
    for i in 0..n {
        assert!(txns.write(&mut s, i, ((i + 1) % n) as usize, 1));
    }
    for i in (0..n).filter(|i| all || *i == n - 1) {
        let r = txns.check(&mut s, i, ((i + 1) % n) as usize);
        assert_eq!(r, Ok(()));
    }
    (s, txns)
}

#[test]
fn a_ring_over_groups_loses_one() {
    for n in 2..=3 {
        for all in [false, true] {
            let (mut s, mut txns) = ring(n, all);
            s.until(|s| !s.victims.is_empty());
            // A round and its questions, no more.
            assert!(s.steps < 200, "{n} {all}: {}", s.steps);
            s.steps(500);
            assert_eq!(s.victims.len(), 1, "{n} {all}");
            let (g, id) = s.victims[0];
            let lost = txns.of(g, id);
            if !all {
                assert_eq!(lost, n - 1, "who looks is who fails");
            }
            let e = s.rep(g).engine().unwrap();
            let r = e.write(id, &key(9), None, false);
            assert_eq!(r, Err(TxnError::InFailedTransaction));
            txns.end(&mut s, lost);
            // The one that waited for it goes on.
            let before = (lost + n - 1) % n;
            assert!(!txns.write(&mut s, before, lost as usize, 1));
        }
    }
}

/// A cycle through several transactions of each group, one of which is in no other.
#[test]
fn a_cycle_goes_through_who_waits_here() {
    let mut s = Groups::new(2);
    let mut txns = Txns::default();
    s.kept = (0..4).map(name).collect();
    // 0 waits in group 1 for 1, that one in there for 2; 2 in group 0 for 3, that one for 0.
    for (n, g, k) in [(0, 0, 1), (3, 0, 2), (1, 1, 1), (2, 1, 2)] {
        assert!(!txns.write(&mut s, n, g, k));
    }
    for (n, g, k) in [(0, 1, 1), (1, 1, 2), (3, 0, 1)] {
        assert!(txns.write(&mut s, n, g, k));
        assert_eq!(txns.check(&mut s, n, g), Ok(()));
        s.steps(100);
        assert_eq!(s.victims, [], "no cycle yet");
    }
    assert!(txns.write(&mut s, 2, 0, 2));
    assert_eq!(txns.check(&mut s, 2, 0), Ok(()));
    s.steps(100);
    assert_eq!(s.victims.len(), 1);
    // One within a group is found at once.
    let mut s = Groups::new(2);
    let mut txns = Txns::default();
    for (n, k) in [(0, 1), (1, 2)] {
        assert!(!txns.write(&mut s, n, 0, k));
    }
    assert!(txns.write(&mut s, 0, 0, 2) && txns.write(&mut s, 1, 0, 1));
    assert_eq!(txns.check(&mut s, 1, 0), Err(TxnError::Deadlock));
}

/// A long wait without a deadlock costs a question a round.
#[test]
fn who_waits_for_nobody_elsewhere_asks_ever_less() {
    let mut s = Groups::new(2);
    let mut txns = Txns::default();
    s.kept = (0..2).map(name).collect();
    assert!(!txns.write(&mut s, 0, 0, 1) && txns.write(&mut s, 1, 0, 1));
    assert_eq!(txns.check(&mut s, 1, 0), Ok(()));
    assert_eq!(txns.check(&mut s, 1, 0), Ok(()));
    s.steps(6_000);
    // Rounds at 0, 0.5, 1.5, 3.5, 7.5, 15.5 and 31.5 seconds.
    assert_eq!(s.asked, 7);
    let id = txns.0[&1][&0].id;
    s.rep(0).engine().unwrap().cancel_wait(id);
    s.steps(10_000);
    assert_eq!((s.asked, s.victims.len()), (7, 0));
}

/// A shared lock has many holders: the cycle goes through any.
#[test]
fn a_cycle_through_one_of_many_holders() {
    let mut s = Groups::new(2);
    let mut txns = Txns::default();
    s.kept = (0..50).map(name).collect();
    for n in 1..50 {
        let b = part(&mut s, txns.0.entry(n).or_default(), n, 0);
        let e = s.rep(0).engine().unwrap();
        let l = e.lock_object(b.id, &key(1), LockMode::Share);
        assert_eq!(l, Ok(Step::Done(())));
    }
    assert!(!txns.write(&mut s, 0, 1, 1));
    assert!(txns.write(&mut s, 33, 1, 1));
    let b = part(&mut s, txns.0.entry(0).or_default(), 0, 0);
    let e = s.rep(0).engine().unwrap();
    let l = e.lock_object(b.id, &key(1), LockMode::Update);
    assert!(matches!(l, Ok(Step::Wait(_))));
    assert_eq!(txns.check(&mut s, 0, 0), Ok(()));
    s.steps(20);
    assert_eq!(s.victims, [(0, b.id)]);
}

fn gives_up(s: &mut Groups, txns: &Txns, n: u64, g: usize) {
    let id = txns.0[&n][&g].id;
    s.rep(g).engine().unwrap().cancel_wait(id);
}

/// The seeker's wait goes on behind another holder while it asks, and behind the first again.
#[test]
fn its_own_wait_is_looked_at_again() {
    let mut s = Groups::new(2);
    let mut txns = Txns::default();
    assert!(!txns.write(&mut s, 1, 1, 1));
    let b = part(&mut s, txns.0.entry(2).or_default(), 2, 0);
    let sp = s.rep(0).engine().unwrap().savepoint(b.id).unwrap();
    assert!(!txns.write(&mut s, 2, 0, 1) && txns.write(&mut s, 1, 0, 1));
    assert_eq!(txns.check(&mut s, 1, 0), Ok(()));
    let whom = sent(&mut s);
    // 2 lets go, 3 takes it, and 2 waits for 1.
    s.rep(0).engine().unwrap().rollback_to(b.id, sp).unwrap();
    assert!(!txns.write(&mut s, 3, 0, 1) && txns.write(&mut s, 2, 1, 1));
    let waits = give(&mut s, &whom[0]);
    let still = give(&mut s, &waits[0]);
    let granted = still.iter().flat_map(|p| give(&mut s, p));
    let granted: Vec<_> = granted.collect();
    // 2 waits no more, and has the first key again.
    gives_up(&mut s, &txns, 2, 1);
    txns.end(&mut s, 3);
    assert!(!txns.write(&mut s, 2, 0, 1));
    granted.iter().for_each(|p| drop(give(&mut s, p)));
    let lost = s.rep(0).take_deadlocked();
    assert!(lost.is_empty(), "2 waits for nobody");
}

/// Two waits for the same transaction are not one that lasted.
#[test]
fn a_later_wait_is_not_the_one_seen() {
    let mut s = Groups::new(3);
    let mut txns = Txns::default();
    for n in 0..3 {
        assert!(!txns.write(&mut s, n, n as usize, 1));
    }
    assert!(txns.write(&mut s, 0, 1, 1) && txns.write(&mut s, 1, 2, 1));
    assert_eq!(txns.check(&mut s, 0, 1), Ok(()));
    let whom = sent(&mut s);
    let waits = give(&mut s, &whom[0]);
    let whom = give(&mut s, &waits[0]);
    assert!(txns.write(&mut s, 2, 0, 1));
    let waits = give(&mut s, &whom[0]);
    // 2 waits no more when its answer arrives.
    gives_up(&mut s, &txns, 2, 0);
    let still = give(&mut s, &waits[0]);
    let granted = give(&mut s, &still[0]);
    assert_eq!(granted.len(), 1, "1 waits still");
    // Nor does 1 when 2 waits again.
    gives_up(&mut s, &txns, 1, 2);
    assert!(txns.write(&mut s, 2, 0, 1));
    let still = give(&mut s, &granted[0]);
    for p in still
        .iter()
        .flat_map(|p| give(&mut s, p))
        .collect::<Vec<_>>()
    {
        give(&mut s, &p);
    }
    let lost = s.rep(1).take_deadlocked();
    assert!(lost.is_empty(), "1 waits for nobody");
}

/// Nor is the wait of another on the way one that lasted, if whom it waited for ran meanwhile: they
/// are asked in the order of the cycle.
#[test]
fn a_wait_that_came_back_to_the_same_is_not_one_that_lasted() {
    let mut s = Groups::new(3);
    let mut txns = Txns::default();
    // 1 waits for 2, that one for 3, which has not begun to wait for 1.
    assert!(!txns.write(&mut s, 2, 0, 1) && !txns.write(&mut s, 1, 2, 1));
    let b = part(&mut s, txns.0.entry(3).or_default(), 3, 1);
    let sp = s.rep(1).engine().unwrap().savepoint(b.id).unwrap();
    assert!(!txns.write(&mut s, 3, 1, 1));
    assert!(txns.write(&mut s, 1, 0, 1) && txns.write(&mut s, 2, 1, 1));
    assert_eq!(txns.check(&mut s, 1, 0), Ok(()));
    let whom = sent(&mut s);
    let waits = give(&mut s, &whom[0]);
    let whom = give(&mut s, &waits[0]);
    // 3 lets go and 4 has it, before 3 waits for 1.
    let e = s.rep(1).engine().unwrap();
    e.rollback_to(b.id, sp).unwrap();
    assert!(!txns.write(&mut s, 4, 1, 1) && txns.write(&mut s, 3, 2, 1));
    let waits = give(&mut s, &whom[0]);
    let still = give(&mut s, &waits[0]);
    // Were 3 asked before 2, or at once with it, it could answer while it waits.
    let of_3 = |p: &&Probe| matches!(p.to, Place::Part(b) if b.group == G + 2);
    let early: Vec<_> = still.iter().filter(of_3).collect();
    let mut granted: Vec<_> = early.iter().flat_map(|p| give(&mut s, p)).collect();
    if granted
        .iter()
        .any(|p| matches!(p.to, Place::Part(b) if b.group == G))
        && still.len() == 1
    {
        granted = granted.iter().flat_map(|p| give(&mut s, p)).collect();
    }
    gives_up(&mut s, &txns, 3, 2);
    txns.end(&mut s, 4);
    assert!(!txns.write(&mut s, 3, 1, 1));
    let late: Vec<_> = still.iter().filter(|p| !of_3(p)).collect();
    granted.extend(late.iter().flat_map(|p| give(&mut s, p)));
    while let Some(p) = granted.pop() {
        granted.extend(give(&mut s, &p));
    }
    let lost = s.rep(0).take_deadlocked();
    assert!(lost.is_empty(), "3 waits for nobody");
}

/// Rings of three and four in every way over two groups: the last to wait finds it alone, at once.
#[test]
fn who_closes_a_cycle_finds_it_wherever_it_leads() {
    for n in 3..=4u64 {
        // In which group each holds what the one before it wants.
        for places in 0..1 << n {
            let at = |i: u64| (places >> (i % n) & 1) as usize;
            let mut s = Groups::new(2);
            let mut txns = Txns::default();
            s.kept = (0..n).map(name).collect();
            for i in 0..n {
                assert!(!txns.write(&mut s, i, at(i), i as u8 + 1));
            }
            for i in 0..n {
                assert!(txns.write(&mut s, i, at(i + 1), ((i + 1) % n) as u8 + 1));
            }
            let what = format!("{n} over {places:b}");
            let here = txns.check(&mut s, n - 1, at(n));
            if here.is_err() {
                assert!((0..n).all(|i| at(i) == at(0)), "{what}: in one group");
                continue;
            }
            s.steps(20);
            let lost: Vec<_> = s.victims.iter().map(|(g, id)| txns.of(*g, *id)).collect();
            assert_eq!(lost, [n - 1], "{what}");
        }
    }
}

/// Steps until a round begins; its questions.
fn next_round(s: &mut Groups) -> Vec<Probe> {
    for _ in 0..1_000 {
        s.step();
        let now = sent(s);
        if !now.is_empty() {
            return now;
        }
    }
    panic!("no round begins")
}

/// A yes that comes after the attempt it was for has ended is too late.
#[test]
fn an_attempt_ends_before_the_promises_to_it() {
    for late in [40, 60] {
        let (mut s, _txns) = ring(2, false);
        // Nobody hears the first round. The second lasts a second, and asks for half of one.
        drop(sent(&mut s));
        let now = next_round(&mut s);
        let yes = all_but_yes(&mut s, now);
        assert_eq!(yes.len(), 1);
        s.steps(late);
        give(&mut s, &yes[0]);
        s.step();
        assert_eq!(s.victims.len(), usize::from(late < 50), "after {late}");
    }
}

/// The next attempt after one that took too long has longer, and what is promised to it lasts as
/// long.
#[test]
fn a_promise_lasts_as_long_as_the_attempt() {
    let (mut s, txns) = ring(2, false);
    drop(sent(&mut s));
    let now = next_round(&mut s);
    drop(all_but_yes(&mut s, now));
    let now = next_round(&mut s);
    let yes = all_but_yes(&mut s, now);
    s.steps(70);
    // The other one looks for its deadlock now: it said that it will not be the victim.
    assert_eq!(txns.check(&mut s, 0, 1), Ok(()));
    let now = sent(&mut s);
    assert!(!now.is_empty());
    assert_eq!(all_but_yes(&mut s, now), []);
    s.steps(20);
    give(&mut s, &yes[0]);
    s.step();
    let (g, id) = s.victims[0];
    assert_eq!((s.victims.len(), txns.of(g, id)), (1, 1));
}

/// Who asks for its own deadlock refuses a higher name, but only for as long as it asks.
#[test]
fn who_asked_in_vain_refuses_nobody() {
    let (mut s, txns) = ring(2, false);
    drop(sent(&mut s));
    assert_eq!(txns.check(&mut s, 0, 1), Ok(()));
    drop(sent(&mut s));
    // Both rounds last a second from here, and nobody hears the yes to the first.
    let mut now = next_round(&mut s);
    let of = |n: u64| move |p: &mut Probe| p.from.name == name(n);
    let first: Vec<_> = now.extract_if(.., of(0)).collect();
    assert_eq!((first.len(), now.len()), (1, 1));
    assert_eq!(all_but_yes(&mut s, first).len(), 1);
    s.steps(55);
    assert_eq!(all_but_yes(&mut s, now).len(), 1);
}

/// Who said that it will not be the victim closes a cycle in its own group as well: it waits for what
/// becomes of the other, and fails only if its own cycle outlasts that.
#[test]
fn a_promise_holds_for_a_cycle_here_too() {
    for lasts in [false, true] {
        let mut s = Groups::new(2);
        let mut txns = Txns::default();
        s.kept = (0..3).map(name).collect();
        // 0 waits here for 1 and for 2; 2 waits for 0 here, and 1 in the other group.
        for n in 1..3 {
            let b = part(&mut s, txns.0.entry(n).or_default(), n, 0);
            let e = s.rep(0).engine().unwrap();
            let l = e.lock_object(b.id, &key(1), LockMode::Share);
            assert_eq!(l, Ok(Step::Done(())));
        }
        assert!(!txns.write(&mut s, 0, 0, 2) && !txns.write(&mut s, 0, 1, 1));
        let here = txns.0[&0][&0].id;
        let e = s.rep(0).engine().unwrap();
        let l = e.lock_object(here, &key(1), LockMode::Update);
        assert!(matches!(l, Ok(Step::Wait(_))));
        assert!(txns.write(&mut s, 1, 1, 1) && txns.write(&mut s, 2, 0, 2));
        assert_eq!(txns.check(&mut s, 1, 1), Ok(()));
        let now = sent(&mut s);
        let yes = all_but_yes(&mut s, now);
        assert_eq!(yes.len(), 1);
        assert_eq!(txns.check(&mut s, 0, 0), Ok(()), "it promised");
        give(&mut s, &yes[0]);
        s.step();
        assert_eq!(s.victims, [(1, txns.0[&1][&1].id)]);
        txns.end(&mut s, 1);
        if !lasts {
            gives_up(&mut s, &txns, 2, 0);
        }
        s.steps(100);
        let more = s.victims.split_off(1);
        assert_eq!(more, [(0, here)][..usize::from(lasts)], "{lasts}");
    }
}
