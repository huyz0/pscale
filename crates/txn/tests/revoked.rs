//! AC-20: a database's key is revoked while a transaction over two groups commits.

mod groups;
mod three;

use groups::*;
use pscale_txn::Say;
use three::*;

/// AC-20: the database's key is revoked in group 1 before its prepare, or once it is prepared,
/// on its leader, on a follower or on all.
#[test]
fn a_revoked_key_makes_no_group_wrong() {
    let mut ends = std::collections::BTreeSet::new();
    for late in [false, true] {
        for who in 0..3 {
            let mut s = Groups::new(2);
            s.kept = vec![name(1)];
            let parts = [s.write(0, name(1), 1, 7), s.write(1, name(1), 1, 7)];
            let l = s.leader(1).unwrap();
            let nodes = [vec![l], vec![(l + 1) % 3], vec![0, 1, 2]][who].clone();
            let revoke = |s: &mut Groups| {
                let nodes = nodes.iter();
                nodes.for_each(|i| s.g[1].nodes[*i].ciphers_mut().revoke(DB));
            };
            if !late {
                revoke(&mut s);
            }
            s.commit(0, &parts).unwrap();
            if late {
                let prepared = |s: &mut Groups| {
                    let e = s.rep(1).engine().unwrap();
                    e.in_doubt().count() == 1
                };
                s.until(prepared);
                revoke(&mut s);
            }
            // Whoever skipped a record of the database is asked, and leads.
            for _ in 0..3 {
                s.steps(300);
                let l = s.leader(1).expect("serves");
                s.heal();
                s.cut(1, l);
                s.until(|s| s.leader(1).is_some_and(|n| n != l));
            }
            s.heal();
            s.steps(2_000);
            let what = format!("late {late}, nodes {nodes:?}");
            let here = s.newest(0, 1);
            match s.end(parts[0]).expect("told") {
                End::Committed => assert!(here.is_some(), "{what}"),
                End::Aborted(_) => assert!(here.is_none(), "{what}"),
                End::Unknown => {}
            }
            ends.insert(here.is_some());
            for i in 0..3 {
                let r = &s.g[1].reps[i];
                let mine = r.memory().latest(&key(1)).map(|v| v.ts);
                // A node that skipped something says so; any other has what was decided.
                let whole = r.parked().is_empty() && mine == here.map(|h| h.0);
                assert!(
                    whole || r.parked().contains(&DB),
                    "{what}: node {i} {mine:?} {here:?}"
                );
            }
            // Where the prepare is, the outcome is, and the first group keeps nothing for ever.
            if here.is_some() {
                assert_eq!(s.rep(1).engine().unwrap().in_doubt().count(), 0, "{what}");
            }
        }
    }
    assert_eq!(
        ends.len(),
        2,
        "one before the prepare aborts, one after commits"
    );
}

/// A leader that skipped the prepare does not say that there is none, nor that the commit is in.
#[test]
fn a_leader_that_skipped_the_prepare_says_nothing_of_it() {
    let mut s = Groups::new(2);
    s.kept = vec![name(1)];
    let parts = [s.write(0, name(1), 1, 7), s.write(1, name(1), 1, 7)];
    let l = s.leader(1).unwrap();
    for i in (0..3).filter(|i| *i != l) {
        s.g[1].nodes[i].ciphers_mut().revoke(DB);
    }
    s.commit(0, &parts).unwrap();
    s.until(|s| s.rep(1).engine().unwrap().in_doubt().count() == 1);
    s.cut(1, l);
    s.until(|s| s.leader(1).is_some_and(|n| n != l));
    assert!(s.rep(1).parked().contains(&DB));
    let ts = pscale_clock::Timestamp::from_parts(1, 0);
    for say in [Say::Prepare, Say::Status, Say::Inquire, Say::Commit(ts)] {
        assert_eq!(s.asked(parts[1], say), [], "{say:?}");
    }
}
