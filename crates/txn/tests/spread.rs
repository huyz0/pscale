//! AC-6, AC-7 and AC-9, step by step: transactions over groups of three nodes each.

mod groups;
mod three;

use std::time::Duration;

use groups::*;
use pscale_txn::{Branch, LockMode, Message, Say};
use three::*;

/// A transaction with a write of key 1 in each of `n` groups, and its commit under way.
fn begun(n: u64) -> (Groups, Vec<Branch>) {
    let mut s = Groups::new(n);
    s.kept = vec![name(1)];
    let parts: Vec<Branch> = (0..n as usize).map(|g| s.write(g, name(1), 1, 7)).collect();
    s.commit(0, &parts).unwrap();
    (s, parts)
}

/// All groups say the same, and what the client heard; whether it committed.
fn agreed(s: &Groups, parts: &[Branch], what: &str) -> bool {
    let all: Vec<_> = (0..s.g.len()).map(|g| s.newest(g, 1)).collect();
    assert!(all.iter().all(|v| *v == all[0]), "{what}: {all:?}");
    let promised = s.sent.iter().filter_map(|m| match m.say {
        Say::Yes(ts) => Some(ts),
        _ => None,
    });
    let least = promised.max().unwrap_or_default();
    assert!(
        all[0].is_none_or(|(ts, _)| ts >= least),
        "{what}: too early"
    );
    match s.end(parts[0]) {
        Some(End::Committed) => assert!(all[0].is_some(), "{what}: lost, though told"),
        Some(End::Aborted(_)) => assert!(all[0].is_none(), "{what}: committed, though told not"),
        Some(End::Unknown) => {}
        None => panic!("{what}: the client never heard"),
    }
    all[0].is_some()
}

#[test]
fn a_commit_over_three_groups_is_one_round_and_leaves_nothing() {
    let (mut s, parts) = begun(3);
    s.until(|s| s.end(parts[0]).is_some());
    assert_eq!(s.end(parts[0]), Some(End::Committed));
    let prepares = s.sent.iter().filter(|m| m.say == Say::Prepare).count();
    assert_eq!(prepares, 2, "asked once each: {:?}", s.sent);
    s.steps(20);
    assert!(agreed(&s, &parts, "no fault"));
    s.kept.clear();
    s.check_clean(&[1]);
    // To each other part: prepare, commit. From it: yes, ack.
    assert_eq!(s.sent.len(), 8, "{:?}", s.sent);
}

#[test]
fn a_part_that_cannot_prepare_aborts_all() {
    let mut s = Groups::new(3);
    let parts: Vec<Branch> = (0..3).map(|g| s.write(g, name(1), 1, 7)).collect();
    let e = s.rep(2).engine().unwrap();
    e.rollback(parts[2].id).unwrap();
    s.commit(0, &parts).unwrap();
    s.until(|s| s.end(parts[0]).is_some());
    let failed = End::Aborted(TxnError::SerializationFailure);
    assert_eq!(s.end(parts[0]), Some(failed));
    s.steps(20);
    assert!(!agreed(&s, &parts, "refused"));
    s.check_clean(&[1]);
    // A part that locked only is one; one that did nothing is not.
    let (a, b) = (s.write(0, name(2), 1, 8), {
        let r = s.rep(1);
        let (id, b) = r.begin_part(name(2), BeginOptions::new(RC)).unwrap();
        let e = r.engine().unwrap();
        e.lock_object(id, &key(1), LockMode::Share).unwrap();
        b
    });
    let c = s.rep(2).begin_part(name(2), BeginOptions::new(RC)).unwrap();
    s.commit(0, &[a, b]).unwrap();
    s.until(|s| s.end(a).is_some());
    assert_eq!(s.end(a), Some(End::Committed));
    let d = s.write(0, name(3), 2, 8);
    s.commit(0, &[d, c.1]).unwrap();
    s.until(|s| s.end(d).is_some());
    assert_eq!(s.end(d), Some(failed));
}

#[test]
fn a_transaction_that_cannot_reach_its_commit_tells_the_others() {
    let mut s = Groups::new(2);
    let mut o = BeginOptions::new(Isolation::Serializable);
    o.read_only = false;
    let (id, a) = s.rep(0).begin_part(name(1), o).unwrap();
    let e = s.rep(0).engine().unwrap();
    e.write(id, &key(1), Some(&[1]), false).unwrap();
    let b = s.write(1, name(1), 1, 1);
    let r = s.commit(0, &[a, b]);
    assert_eq!(r, Err(TxnError::SerializableAcrossGroups));
    assert_eq!(TxnError::SerializableAcrossGroups.sqlstate(), "0A000");
    s.steps(3);
    s.check_clean(&[1]);
    // And so does a ROLLBACK.
    let b = s.write(1, name(2), 1, 1);
    s.rep(0).abandon(a, DB, &[b]);
    s.steps(3);
    s.check_clean(&[1]);
}

/// What happens to one message, the `n`th sent.
#[derive(Clone, Copy, Debug)]
enum Fault {
    Lost,
    Twice,
    /// Its sender's group loses its leader; the message arrives.
    From,
    /// The group it goes to loses its leader: the old one gets it too.
    To,
    /// The same, once it has arrived.
    Later,
}

fn hit(s: &mut Groups, m: Message, f: Fault) -> Vec<u64> {
    let cut = |s: &mut Groups, b: Branch| {
        let g = (b.group - G) as usize;
        if let Some(l) = s.leader(g) {
            s.cut(g, l);
        }
    };
    match f {
        Fault::Lost => return vec![],
        Fault::Twice => return vec![0, 0, 1, 7, 300],
        Fault::From => cut(s, m.from),
        Fault::To => cut(s, m.to),
        Fault::Later => {}
    }
    vec![0]
}

/// Waits for the end of everything after a fault, and checks it.
fn settle(mut s: Groups, parts: &[Branch], what: &str) -> bool {
    s.steps(400);
    s.heal();
    s.kept.clear();
    s.steps(1_500);
    let committed = agreed(&s, parts, what);
    s.check_clean(&[1]);
    committed
}

#[test]
fn every_message_lost_repeated_or_met_by_another_leader() {
    let (mut committed, mut aborted) = (0, 0);
    for f in [
        Fault::Lost,
        Fault::Twice,
        Fault::From,
        Fault::To,
        Fault::Later,
    ] {
        for n in 0..8 {
            let (mut s, parts) = begun(3);
            let (mut seen, mut later) = (0, None);
            for _ in 0..40 {
                if let Some((g, 0)) = later {
                    let l = s.leader(g).expect("serves");
                    s.cut(g, l);
                }
                later = later.and_then(|(g, n): (usize, u32)| Some((g, n.checked_sub(1)?)));
                s.step_with(|s, m| {
                    seen += 1;
                    if seen != n + 1 {
                        return vec![0];
                    }
                    if matches!(f, Fault::Later) {
                        later = Some(((m.to.group - G) as usize, 1));
                    }
                    hit(s, m, f)
                });
            }
            assert!(seen > n, "{f:?} {n}: only {seen} messages");
            match settle(s, &parts, &format!("{f:?} {n}")) {
                true => committed += 1,
                false => aborted += 1,
            }
        }
    }
    assert!(committed > 20 && aborted >= 2, "{committed} and {aborted}");
}

#[test]
fn every_step_with_a_leader_lost() {
    let (mut committed, mut aborted) = (0, 0);
    for g in 0..3 {
        for at in 0..12 {
            let (mut s, parts) = begun(3);
            s.steps(at);
            let l = s.leader(g).expect("serves");
            s.cut(g, l);
            match settle(s, &parts, &format!("group {g} at {at}")) {
                true => committed += 1,
                false => aborted += 1,
            }
        }
    }
    assert!(committed > 5 && aborted > 3, "{committed} and {aborted}");
}

#[test]
fn a_part_nobody_names_ends_and_a_named_one_stays() {
    let mut s = Groups::new(2);
    let _gone = s.write(1, name(1), 1, 7);
    let _stays = s.write(1, name(2), 2, 7);
    s.kept = vec![name(2)];
    let free = |s: &mut Groups, k: u8| {
        let e = s.rep(1).engine().unwrap();
        let id = e.begin(BeginOptions::new(RC));
        let w = e.write(id, &key(k), Some(&[0]), false).unwrap();
        e.rollback(id).unwrap();
        w == Step::Done(())
    };
    s.steps(900);
    assert!(!free(&mut s, 1), "ten seconds are not over");
    s.steps(5_100);
    assert!(free(&mut s, 1));
    assert!(
        !free(&mut s, 2),
        "a minute idle, and its node still names it"
    );
    s.kept.clear();
    s.steps(1_010);
    assert!(free(&mut s, 2));
}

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

/// AC-19: two groups change leader back to back, each clock wrong the other way.
#[test]
fn a_new_leader_prepares_above_every_snapshot_of_the_one_before() {
    for skew in [[8, 0], [0, 8], [8, 8]] {
        let mut s = Groups::new(2);
        for t in &mut s.g {
            t.error = Some(Duration::from_millis(8));
        }
        let (mut last, mut served) = (vec![], [pscale_clock::Timestamp::ZERO; 2]);
        for round in 0..6u8 {
            // A snapshot that one group gives and both serve.
            let from = usize::from(round % 2);
            let ms = Duration::from_millis(skew[from]);
            let ts = {
                let now = s.g[from].now + ms;
                let r = s.rep(from);
                r.advance_within(pscale_clock::Bounds::around(now, Duration::from_millis(8)));
                let e = r.engine().unwrap();
                let id = e.begin(BeginOptions::new(RR));
                let ts = e.view(id).unwrap().ts();
                e.rollback(id).unwrap();
                ts
            };
            for (g, served) in served.iter_mut().enumerate() {
                let e = s.rep(g).engine().unwrap();
                let id = e.begin(BeginOptions::new(RR));
                e.snapshot_at(id, DB, ts)
                    .expect("no valid snapshot is refused");
                e.rollback(id).unwrap();
                *served = (*served).max(ts);
            }
            for g in 0..2 {
                let l = s.leader(g).unwrap();
                s.heal();
                s.cut(g, l);
                s.until(|s| s.leader(g).is_some_and(|n| n != l));
            }
            let n = name(u64::from(round));
            let parts = [s.write(0, n, round, 1), s.write(1, n, round, 1)];
            s.commit(0, &parts).expect("no valid prepare is refused");
            s.until(|s| s.end(parts[0]).is_some());
            assert_eq!(s.end(parts[0]), Some(End::Committed));
            s.heal();
            s.steps(100);
            let (at, _) = s.newest(1, round).expect("committed");
            assert!(at > served[0] && at > served[1], "round {round}");
            last.push(at);
        }
        assert!(last.is_sorted());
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

/// Having no record of a part proves something only of parts of this term or before.
#[test]
fn only_a_leader_that_must_know_says_there_is_none() {
    let mut s = Groups::new(2);
    let b = s.write(1, name(1), 1, 7);
    let ts = pscale_clock::Timestamp::from_parts(1, 0);
    let answers = [
        (Say::Prepare, Say::No),
        (Say::Status, Say::No),
        (Say::Inquire, Say::Abort),
        (Say::Commit(ts), Say::Ack),
    ];
    for (say, answer) in answers {
        let unknown = Branch { id: 77, ..b };
        assert_eq!(s.asked(unknown, say), [answer]);
        let newer = Branch {
            term: b.term + 1,
            ..unknown
        };
        assert_eq!(s.asked(newer, say), [], "a later leader's: {say:?}");
    }
    // Open: only its end makes a no final.
    assert_eq!(s.asked(b, Say::Inquire), []);
    assert_eq!(s.asked(b, Say::Status), [Say::No]);
    let e = s.rep(1).engine().unwrap();
    let w = e.write(b.id, &key(2), Some(&[1]), false);
    assert_eq!(w, Err(TxnError::NoSuchTxn));
}

#[test]
fn a_group_that_never_answers_does_not_hold_the_others() {
    let mut s = Groups::new(2);
    let parts = [s.write(0, name(1), 1, 7), s.write(1, name(1), 1, 7)];
    (0..3).for_each(|i| s.cut(1, i));
    s.steps(300);
    s.commit(0, &parts).unwrap();
    s.kept = vec![name(1)];
    s.steps(990);
    assert_eq!(s.end(parts[0]), None, "it may answer yet");
    s.steps(20);
    let failed = End::Aborted(TxnError::SerializationFailure);
    assert_eq!(s.end(parts[0]), Some(failed));
    s.heal();
    s.until(|s| s.leader(1).is_some());
    s.steps(100);
    assert!(!agreed(&s, &parts, "no answer"));
    s.check_clean(&[1]);
}

/// AC-11: a new leader serves only once it may show all that it replayed.
#[test]
fn a_new_leader_waits_for_the_commits_of_the_one_before() {
    let mut s = Groups::new(1);
    let error = Duration::from_secs(4);
    s.g[0].error = Some(error);
    s.steps(1);
    (s.g[0].reps.iter_mut()).for_each(|r| r.set_spread(DB, true));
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

/// How many entries of transactions the nodes of group `g` applied.
fn records(s: &Groups, g: usize) -> u64 {
    let t = &s.g[g];
    let l = t.leader(&[0, 1, 2]).expect("leads");
    t.nodes[l].raft(t.group).unwrap().last_index()
}

/// AC-6: over k groups there are k prepares, the outcome of the first, and k - 1 outcomes; a group
/// that was only read from, or asked for nothing, logs nothing.
#[test]
fn the_logs_get_two_records_a_group_and_a_reader_none() {
    let mut s = Groups::new(4);
    s.steps(5);
    let before: Vec<u64> = (0..4).map(|g| records(&s, g)).collect();
    let parts: Vec<Branch> = (0..3).map(|g| s.write(g, name(1), 1, 7)).collect();
    let r = s.rep(3);
    let (id, _) = r.begin_part(name(1), BeginOptions::new(RC)).unwrap();
    let e = r.engine().unwrap();
    assert!(matches!(e.read(id, &key(1)), Ok(Step::Done(_))));
    s.commit(0, &parts).unwrap();
    s.steps(30);
    assert_eq!(s.end(parts[0]), Some(End::Committed));
    let grew: Vec<u64> = (0..4).map(|g| records(&s, g) - before[g]).collect();
    assert_eq!(grew, [2, 2, 2, 0]);
    // The part that only read ends with its name.
    s.steps(1_100);
    let e = s.rep(3).engine().unwrap();
    assert_eq!(e.rollback(id), Err(TxnError::NoSuchTxn));
}
