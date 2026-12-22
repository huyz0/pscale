//! AC-20: a database's key is revoked while a transaction over two groups commits.

mod groups;
mod three;

use groups::*;
use pscale_txn::Say;
use three::*;

/// The key is revoked in the group that decides or in the other, before its prepare or once it is
/// prepared, on its leader, on a follower or on all.
#[test]
fn a_revoked_key_makes_no_group_wrong() {
    let mut ends = std::collections::BTreeMap::new();
    for (g, late, who) in (0..12).map(|n| (n % 2, n / 2 % 2 == 1, n / 4)) {
        let mut s = Groups::new(2);
        s.kept = vec![name(1)];
        let parts = [s.write(0, name(1), 1, 7), s.write(1, name(1), 1, 7)];
        let l = s.leader(g).unwrap();
        let nodes = [vec![l], vec![(l + 1) % 3], vec![0, 1, 2]][who].clone();
        let what = format!("group {g} late {late}, nodes {nodes:?} of leader {l}");
        let revoke = |s: &mut Groups| {
            let nodes = nodes.iter();
            nodes.for_each(|i| s.g[g].nodes[*i].ciphers_mut().revoke(DB));
        };
        if !late {
            revoke(&mut s);
        }
        let begun = s.commit(0, &parts);
        if late {
            s.until(|s| s.rep(g).engine().unwrap().in_doubt().count() == 1);
            revoke(&mut s);
        }
        // Whoever skipped a record of the database is asked, and leads.
        for _ in 0..3 {
            s.steps(300);
            let l = s.leader(g).expect("serves");
            s.heal();
            s.cut(g, l);
            s.until(|s| s.leader(g).is_some_and(|n| n != l));
        }
        s.heal();
        s.steps(2_000);
        // What each node has: a version, nothing, or a gap that it knows of.
        let mut had = std::collections::BTreeSet::new();
        for t in &s.g {
            for r in &t.reps {
                let doubt = r.kept_outcomes().count();
                let whole = r.parked().is_empty();
                let mine = r.memory().latest(&key(1)).map(|v| v.ts);
                had.extend(whole.then_some(mine));
                assert!(doubt <= 1, "{what}");
            }
        }
        let mut other = |g: usize| s.rep(g).engine().unwrap().in_doubt().count();
        let waits = other(1 - g);
        // A group in doubt has not applied it yet; every other node agrees.
        let made: Vec<_> = had.iter().flatten().collect();
        assert!(made.len() <= 1, "{what}: {had:?}");
        assert!(waits > 0 || had.len() <= 1, "{what}: {had:?}");
        let end = match begun {
            Ok(began) => {
                assert!(began);
                s.end(parts[0]).expect("told")
            }
            Err(e) => End::Aborted(e),
        };
        match end {
            End::Committed => assert_eq!(made.len(), 1, "{what}"),
            End::Aborted(_) => assert_eq!(made.len(), 0, "{what}"),
            End::Unknown => {}
        }
        // The other group is in doubt only while nobody who knows leads the one that decides.
        if waits > 0 {
            assert_eq!(g, 0, "{what}: the first group never waits for another");
            assert!(s.rep(0).parked().contains(&DB), "{what}");
        }
        *ends.entry(format!("{end:?}")[..2].to_string()).or_insert(0) += 1;
    }
    assert!(ends["Co"] >= 3 && ends["Ab"] >= 2, "{ends:?}");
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
