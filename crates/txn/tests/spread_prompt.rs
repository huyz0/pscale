//! A leader goes on with a commit over groups in the step in which something happens to it. It
//! also looks at every one ten times a second, which would hide that it did not: so each case is
//! run with its events at every distance from such a look, and the slowest counts.

mod groups;
mod three;

use groups::*;
use pscale_txn::{Branch, Say, Standing};
use three::*;

/// The database of every key.
const DB: u64 = pscale_txn::SPREAD | 10;

/// Steps of 10 ms from one look at all to the next.
const LOOK: u64 = 10;

/// Two parts, each with a write of key 1, in windows of `window` bytes, `at` steps late.
fn two(at: u64, window: Option<usize>) -> (Groups, [Branch; 2]) {
    let window = window.unwrap_or(Settings::default().window_bytes);
    let mut s = Groups::with_window(2, window);
    s.kept = vec![name(1)];
    s.steps(at);
    let parts = [s.write(0, name(1), 1, 7), s.write(1, name(1), 1, 7)];
    (s, parts)
}

/// The steps until `done`.
fn count(s: &mut Groups, done: impl FnMut(&mut Groups) -> bool) -> u64 {
    let from = s.steps;
    s.until(done);
    s.steps - from
}

/// The outcome is in the log of the group that decides.
fn decided(s: &mut Groups) -> bool {
    s.rep(0).kept_outcomes().count() == 1
}

fn slowest(case: impl Fn(u64) -> u64) -> u64 {
    (0..LOOK).map(case).max().unwrap()
}

#[test]
fn a_prepare_that_is_durable_last_decides_at_once() {
    let steps = slowest(|at| {
        let (mut s, parts) = two(at, None);
        assert_eq!(s.commit(0, &parts), Ok(true));
        let l = s.leader(0).unwrap();
        s.cut(0, l);
        s.until(|s| s.sent.iter().any(|m| matches!(m.say, Say::Yes(_))));
        s.steps(2);
        s.heal();
        s.until(|s| {
            let of = s.rep(0).engine().unwrap().standing(&parts[0]);
            matches!(of, Standing::Prepared(_))
        });
        count(&mut s, |s| s.end(parts[0]) == Some(End::Committed))
    });
    assert!(steps <= 2, "{steps} steps");
}

#[test]
fn a_no_ends_it_at_once() {
    let steps = slowest(|at| {
        let (mut s, parts) = two(at, None);
        s.g[1].error = None;
        assert_eq!(s.commit(0, &parts), Ok(true));
        s.until(|s| s.sent.iter().any(|m| matches!(m.say, Say::No(_))));
        count(&mut s, |s| s.end(parts[0]).is_some())
    });
    assert!(steps <= 4, "{steps} steps");
}

/// The client hears it from the log; so do the other groups, from this one.
#[test]
fn a_dropped_prepare_ends_the_other_parts_at_once() {
    let steps = slowest(|at| {
        let (mut s, parts) = two(at, None);
        assert_eq!(s.commit(0, &parts), Ok(true));
        let l = s.leader(0).unwrap();
        s.g[0].nodes[l].ciphers_mut().revoke(DB);
        s.until(|s| s.end(parts[0]).is_some());
        assert!(matches!(s.end(parts[0]), Some(End::Aborted(_))));
        s.g[0].nodes[l].ciphers_mut().restore(DB);
        count(&mut s, |s| s.sent.iter().any(|m| m.say == Say::Abort))
    });
    assert!(steps <= 1, "{steps} steps");
}

/// Outcomes are logged under database 0.
#[test]
fn an_outcome_dropped_on_its_way_goes_again_at_once() {
    let steps = slowest(|at| {
        let (mut s, parts) = two(at, None);
        assert_eq!(s.commit(0, &parts), Ok(true));
        s.until(|s| s.sent.iter().any(|m| matches!(m.say, Say::Yes(_))));
        s.step();
        let l = s.leader(0).unwrap();
        let t = &mut s.g[0];
        t.nodes[l].ciphers_mut().revoke(0);
        let (n, h) = (&mut t.nodes[l], &mut t.hosts[l]);
        n.close_windows(&mut t.reps[l].host(h));
        t.nodes[l].ciphers_mut().restore(0);
        count(&mut s, decided)
    });
    assert!(steps <= 4, "{steps} steps");
}

#[test]
fn an_outcome_without_a_key_goes_once_it_is_there() {
    let steps = slowest(|at| {
        let (mut s, parts) = two(at, None);
        assert_eq!(s.commit(0, &parts), Ok(true));
        let l = s.leader(0).unwrap();
        s.g[0].nodes[l].ciphers_mut().revoke(0);
        s.until(|s| s.end(parts[0]) == Some(End::Committed));
        s.steps(3);
        assert!(!decided(&mut s), "its outcome is not logged");
        s.g[0].nodes[l].ciphers_mut().restore(0);
        count(&mut s, decided)
    });
    assert!(steps <= 4, "{steps} steps");
}

#[test]
fn the_others_hear_of_a_commit_at_once() {
    let steps = slowest(|at| {
        let (mut s, parts) = two(at, None);
        assert_eq!(s.commit(0, &parts), Ok(true));
        s.until(decided);
        count(&mut s, |s| {
            s.sent.iter().any(|m| matches!(m.say, Say::Commit(_)))
        })
    });
    assert!(steps <= 1, "{steps} steps");
}

#[test]
fn an_outcome_dropped_as_it_is_given_goes_again_at_once() {
    let steps = slowest(|at| {
        // Two records close a window.
        let (mut s, parts) = two(at, Some(100));
        assert_eq!(s.commit(0, &parts), Ok(true));
        s.until(|s| {
            let yes = s.wire.iter().any(|(_, m)| matches!(m.say, Say::Yes(_)));
            yes && s.rep(0).engine().unwrap().in_doubt().count() == 1
        });
        let l = s.leader(0).unwrap();
        let other = s.g[0].commit(l, &key(5), 1).unwrap();
        s.g[0].nodes[l].ciphers_mut().revoke(DB);
        s.deliver(0);
        let lost = s.g[0].reps[l].take_failed();
        assert_eq!(lost.iter().map(|(id, _)| *id).collect::<Vec<_>>(), [other]);
        let said = s.asked(parts[0], Say::Status);
        assert!(matches!(said[..], [Say::Yes(_)]), "none is on its way");
        s.g[0].nodes[l].ciphers_mut().restore(DB);
        count(&mut s, decided)
    });
    assert!(steps <= 4, "{steps} steps");
}
