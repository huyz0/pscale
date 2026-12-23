//! AC-11 and AC-19, step by step: groups whose nodes' clocks are apart.

mod groups;
mod three;

use std::time::Duration;

use groups::*;
use pscale_txn::Say;
use three::*;

/// The database of every key.
const DB: u64 = pscale_txn::SPREAD | 10;

/// AC-11 over groups: a reader waits while the clocks may still be behind a commit, on the
/// coordinator's side and the others'.
#[test]
fn nobody_sees_a_commit_before_the_clocks_are_past_it() {
    let (mut s, parts) = begun(2);
    s.g.iter_mut()
        .for_each(|t| t.pace = Duration::from_millis(1));
    let (mut seen, mut told) = ([None; 2], None);
    for _ in 0..60 {
        s.step();
        for (g, seen) in seen.iter_mut().enumerate() {
            let earliest = (s.g[g].now + s.g[g].ahead).as_nanos() / 1_000 - 4_000;
            let e = s.rep(g).engine().unwrap();
            let id = e.begin(BeginOptions::new(RC));
            let got = e.read(id, &key(1)).unwrap();
            if let Step::Done(v) = got
                && v.has().expect("no files").is_some()
                && seen.is_none()
            {
                *seen = Some(earliest);
            }
            e.rollback(id).unwrap();
        }
        if s.end(parts[0]).is_some() && told.is_none() {
            told = Some(s.g[0].now.as_nanos() / 1_000 - 4_000);
        }
    }
    let (ts, _) = s.newest(0, 1).expect("committed");
    assert_eq!(s.newest(1, 1), Some((ts, 7)));
    assert!(told.expect("told at last") > ts.micros());
    assert!(seen.iter().all(|s| s.expect("seen at last") > ts.micros()));
}

/// AC-19: two groups change leader back to back, from the node furthest ahead to one behind, faster
/// than the clocks are apart, each node with an error of its own.
#[test]
fn a_new_leader_prepares_above_every_snapshot_of_the_one_before() {
    let ms = Duration::from_millis;
    let mut s = Groups::new(2);
    // True time is 8 ms ahead of `now`.
    let clocks = |ahead: usize| {
        let behind = [(ms(0), ms(8)), (ms(5), ms(3))];
        let mut c = [behind[0]; 3];
        c[(ahead + 1) % 3] = behind[1];
        c[ahead] = (ms(16), ms(8));
        c
    };
    for round in 0..6u8 {
        for g in 0..2 {
            let l = s.leader(g).unwrap();
            s.g[g].clocks = Some(clocks(l));
        }
        s.steps(3);
        // The latest snapshot any node may begin, which both groups serve.
        let from = usize::from(round % 2);
        let latest = (s.g[from].now + ms(16) + ms(8)).as_nanos() / 1_000;
        let ts = pscale_clock::Timestamp::from_parts(latest, 0);
        for g in 0..2 {
            let e = s.rep(g).engine().unwrap();
            let id = e.begin(BeginOptions::new(RR));
            let r = e.snapshot_at(id, DB, ts);
            assert!(r.is_ok(), "a valid snapshot is refused: {r:?}");
            e.rollback(id).unwrap();
        }
        s.g.iter_mut()
            .for_each(|t| t.pace = Duration::from_micros(10));
        for g in 0..2 {
            let l = s.leader(g).unwrap();
            s.heal();
            s.cut(g, l);
            s.until(|s| s.leader(g).is_some_and(|n| n != l));
            // Nor does the new leader refuse it, though it is behind.
            let e = s.rep(g).engine().unwrap();
            let id = e.begin(BeginOptions::new(RR));
            let r = e.snapshot_at(id, DB, ts);
            assert!(r.is_ok(), "a valid snapshot is refused: {r:?}");
            e.rollback(id).unwrap();
        }
        let n = name(u64::from(round));
        let parts = [s.write(0, n, round, 1), s.write(1, n, round, 1)];
        let r = s.commit(0, &parts);
        assert_eq!(r, Ok(true), "a valid prepare is refused");
        let took = (s.g[0].now + ms(24)).as_nanos() / 1_000 - latest;
        assert!(took < 24_000, "too slow to show anything: {took}");
        s.g.iter_mut().for_each(|t| t.pace = ms(10));
        s.until(|s| s.end(parts[0]).is_some());
        assert_eq!(s.end(parts[0]), Some(End::Committed));
        s.heal();
        s.steps(100);
        let (at, _) = s.newest(1, round).expect("committed");
        assert!(at > ts, "round {round}: {at:?} {ts:?}");
    }
}

/// A group whose own clock no right clocks explain prepares nothing; what is decided it takes.
#[test]
fn a_clock_too_far_ahead_prepares_nothing() {
    for (over, end) in [
        (-1_000, End::Committed),
        (1_000, End::Aborted(TxnError::ClockTooFar)),
    ] {
        let mut s = Groups::new(2);
        let far = |s: &Groups, over: i64| {
            let t = &s.g[1];
            let latest = (t.now + t.ahead + t.error.unwrap()).as_nanos() / 1_000;
            pscale_clock::Timestamp::from_parts((latest as i64 + 44_000 + over) as u64, 0)
        };
        // An outcome this far ahead, or further, is taken.
        let b = s.write(1, name(9), 9, 1);
        assert_eq!(s.asked(b, Say::Prepare(0)), []);
        s.until(|s| s.rep(1).engine().unwrap().in_doubt().count() == 1);
        s.g.iter_mut()
            .for_each(|t| t.pace = Duration::from_micros(1));
        s.steps(1);
        let ts = far(&s, over);
        s.asked(b, Say::Commit(ts));
        s.steps(5);
        assert_eq!(s.rep(1).engine().unwrap().in_doubt().count(), 0);
        assert_eq!(s.newest(1, 9), Some((ts, 1)));
        let parts = [s.write(0, name(1), 1, 7), s.write(1, name(1), 1, 7)];
        assert_eq!(s.commit(0, &parts), Ok(true));
        s.steps(10);
        s.g.iter_mut()
            .for_each(|t| t.pace = Duration::from_millis(10));
        s.until(|s| s.end(parts[0]).is_some());
        assert_eq!(s.end(parts[0]), Some(end), "{over}");
    }
}

/// The floor that makes AC-19 hold however fast the change is: elections here take longer.
#[test]
fn a_new_leaders_clock_starts_above_what_any_right_clock_gave() {
    let (mut s, parts) = begun(2);
    s.until(|s| s.end(parts[0]).is_some());
    s.steps(20);
    let l = s.leader(1).unwrap();
    s.cut(1, l);
    let others: Vec<usize> = (0..3).filter(|i| *i != l).collect();
    let was = s.g[1].leader(&others);
    assert_eq!(was, None);
    s.until(|s| s.g[1].leader(&others).is_some());
    let latest = (s.g[1].now + s.g[1].ahead).as_nanos() / 1_000 + 4_000;
    // From here on time crawls: it serves at once.
    s.g[1].pace = Duration::from_micros(10);
    s.until(|s| s.leader(1).is_some_and(|n| n != l));
    let e = s.rep(1).engine().unwrap();
    let id = e.begin(BeginOptions::new(RR));
    let ts = e.view(id).unwrap().ts().micros();
    assert!(ts >= latest + 20_000, "{ts} {latest}");
    assert!(ts <= latest + 21_000, "{ts} {latest}");
}

/// AC-11: a new leader serves only once it may show all that it replayed.
#[test]
fn a_new_leader_waits_for_the_commits_of_the_one_before() {
    let mut s = Groups::new(1);
    let error = Duration::from_secs(4);
    s.g[0].error = Some(error);
    s.steps(1);
    let l = s.leader(0).unwrap();
    s.g[0].write(l, 1);
    s.steps(2);
    let (ts, _) = s.newest(0, 0).expect("applied");
    s.cut(0, l);
    s.until(|s| s.leader(0).is_some_and(|n| n != l));
    let earliest = s.g[0].now.as_nanos() / 1_000 - 4_000_000;
    assert!(earliest > ts.micros(), "{earliest} {ts:?}");
    assert!(earliest < ts.micros() + 100_000, "and no longer");
}

/// AC-52: it does so though it has seen no key of any database.
#[test]
fn a_new_leader_that_has_seen_nothing_starts_there_too() {
    let mut s = Groups::new(1);
    let l = s.leader(0).unwrap();
    s.cut(0, l);
    let others: Vec<usize> = (0..3).filter(|i| *i != l).collect();
    // The old leader's clock is as far ahead as it may be, the others' as far behind.
    let ms = Duration::from_millis;
    let mut clocks = [(ms(0), ms(8)); 3];
    clocks[l] = (ms(16), ms(8));
    s.g[0].clocks = Some(clocks);
    s.until(|s| s.g[0].leader(&others).is_some());
    let served = (s.g[0].now + ms(16) + ms(8)).as_nanos() / 1_000;
    s.g[0].pace = Duration::from_micros(10);
    s.until(|s| s.leader(0).is_some_and(|n| n != l));
    let e = s.rep(0).engine().unwrap();
    let id = e.begin(BeginOptions::new(RR));
    let ts = e.view(id).unwrap().ts().micros();
    // Its own latest time is 16 ms below what the old one may have served, and it starts 20 above.
    assert!(ts >= served + 4_000, "{ts} {served}");
    assert!(ts <= served + 5_000, "{ts} {served}");
}
