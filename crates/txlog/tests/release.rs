//! A recovery that dies with promises in hand leaves voters bound to it, in a group that works without
//! them. Its leader writes the config record again and takes them back: every voter holds every
//! acknowledged record at the end, and no other recovery was needed for it.

mod common;

use std::collections::BTreeSet;
use std::time::Duration;

use common::cluster::{GROUP, Shared, TxNode, check_end, world};
use common::invariants::advance;
use common::matrix::{leader, settings, tokyo};
use pscale_raft::{Raft, RecoveryPhase};
use pscale_sim::{Config, Entropy, NodeId, World};

fn raft(w: &World<TxNode>, n: NodeId) -> &Raft {
    w.node(n).node.as_ref().unwrap().raft(GROUP).unwrap()
}

fn run_for(w: &mut World<TxNode>, shared: &Shared, ms: u64) {
    let until = w.now() + Duration::from_millis(ms);
    advance(w, shared, &BTreeSet::new(), until);
}

/// How many voters a dead recovery left bound, and whether the group went on in its first epoch.
fn one(seed: u64) -> (usize, bool) {
    let mut config = Config::new(seed);
    (config.loss, config.duplicate) = (0.01, 0.01);
    let every = Duration::from_millis(80);
    let (mut w, shared) = world(tokyo(), config, settings(), 250, every);
    let mut rng = Entropy::new(seed ^ 0xb0);
    run_for(&mut w, &shared, 2_000);
    let l = leader(&w).expect("a leader");
    // Three without the leader: enough for a recovery, and what is left is no quorum.
    let mut cut: Vec<NodeId> = (0..6).filter(|&n| n != l).collect();
    while cut.len() > 3 {
        cut.remove(rng.below(cut.len() as u64) as usize);
    }
    let rest: Vec<NodeId> = (0..6).filter(|n| !cut.contains(n)).collect();
    w.partition(&cut, &rest);
    // Until one of them has promised a recovery that another drives.
    let drives = |w: &World<TxNode>, n| w.node(n).node.as_ref().unwrap().recoverer(GROUP).is_some();
    let deadline = w.now() + Duration::from_secs(12);
    while !(cut.iter()).any(|&n| raft(&w, n).promised() > 0 && !drives(&w, n)) {
        assert!(w.now() < deadline, "seed {seed}: no recovery");
        run_for(&mut w, &shared, 1);
    }
    let promised = |w: &World<TxNode>, n: &NodeId| raft(w, *n).promised() > 0;
    let bound = cut.iter().filter(|n| promised(&w, n)).count();
    // The recovery dies as every node restarts; the next election comes long before another recovery.
    (0..6).for_each(|n| w.crash(n));
    run_for(&mut w, &shared, 100);
    w.heal();
    for n in 0..6 {
        w.node_mut(n).settings.recover_after_ticks = 1_000;
        w.restart(n, |a, r| a.reboot(r));
    }
    run_for(&mut w, &shared, 30_000);
    check_end(&w, &shared);
    let c = shared.config.borrow();
    // With three bound no quorum was left: another recovery is what helps then.
    let same = c.record.epoch == 0;
    let all = c.record.voters.len() == 6;
    let writes = c.puts - c.recoverer_puts;
    assert!(
        !same || (all && writes <= bound as u64),
        "seed {seed}: {writes} {:?}",
        c.record
    );
    (bound, same)
}

#[test]
fn voters_bound_by_a_dead_recovery_come_back() {
    let runs: Vec<(usize, bool)> = (0..20).map(one).collect();
    let freed = runs.iter().filter(|(bound, same)| *bound > 0 && *same);
    assert!(freed.count() >= 10, "{runs:?}");
}

/// The recovery lives on but cannot reach a third voter for a while, and the group elects a leader
/// meanwhile or does not: whichever writes the record first wins, and the other must not harm it.
#[test]
fn a_release_races_the_recovery_it_ends() {
    let (mut installed, mut released) = (0, 0);
    for seed in 100..140 {
        let mut config = Config::new(seed);
        (config.loss, config.duplicate) = (0.02, 0.02);
        let every = Duration::from_millis(80);
        let (mut w, shared) = world(tokyo(), config, settings(), 250, every);
        let mut rng = Entropy::new(seed);
        run_for(&mut w, &shared, 2_000);
        let l = leader(&w).expect("a leader");
        let cut: Vec<NodeId> = (0..6).filter(|&n| n != l).skip(2).collect();
        let rest: Vec<NodeId> = (0..6).filter(|n| !cut.contains(n)).collect();
        w.partition(&cut, &rest);
        let drives =
            |w: &World<TxNode>, n| w.node(n).node.as_ref().unwrap().recoverer(GROUP).is_some();
        let promised = |w: &World<TxNode>, n| raft(w, n).promised() > 0;
        let deadline = w.now() + Duration::from_secs(12);
        while !cut.iter().any(|&n| promised(&w, n)) {
            assert!(w.now() < deadline, "seed {seed}: no recovery");
            run_for(&mut w, &shared, 1);
        }
        // Whoever has not promised restarts, out of the recoverer's reach until some time later.
        let free: Vec<NodeId> = (0..6)
            .filter(|&n| !promised(&w, n) && !drives(&w, n))
            .collect();
        let bound: Vec<NodeId> = (0..6).filter(|n| !free.contains(n)).collect();
        free.iter().for_each(|&n| w.crash(n));
        run_for(&mut w, &shared, 20);
        w.heal();
        let live: Vec<NodeId> = bound.into_iter().filter(|&n| drives(&w, n)).collect();
        for d in live {
            for &n in &free {
                w.cut(d, n);
                w.cut(n, d);
            }
        }
        free.iter().for_each(|&n| w.restart(n, |a, r| a.reboot(r)));
        run_for(&mut w, &shared, rng.below(4_000));
        w.heal();
        run_for(&mut w, &shared, 40_000);
        check_end(&w, &shared);
        let c = shared.config.borrow();
        installed += usize::from(c.record.epoch > 0);
        released += usize::from(c.record.epoch == 0 && c.puts > c.recoverer_puts);
    }
    assert!(installed >= 5 && released >= 5, "{installed} {released}");
}

/// A recovery wins, and its node restarts while one survivor has not heard of it. The leader of the new
/// epoch takes in whoever was left out, without another recovery.
#[test]
fn a_voter_that_the_recovery_did_not_reach_joins_the_group() {
    let mut joined = 0;
    for seed in 200..220 {
        let mut config = Config::new(seed);
        (config.loss, config.duplicate) = (0.01, 0.01);
        let every = Duration::from_millis(80);
        let (mut w, shared) = world(tokyo(), config, settings(), 250, every);
        run_for(&mut w, &shared, 2_000);
        let l = leader(&w).expect("a leader");
        let left: Vec<NodeId> = (0..6).filter(|&n| n != l).skip(2).collect();
        let lost: Vec<NodeId> = (0..6).filter(|n| !left.contains(n)).collect();
        lost.iter().for_each(|&n| w.crash(n));
        let installs = |w: &World<TxNode>, n: NodeId| {
            let r = w.node(n).node.as_ref().unwrap().recoverer(GROUP);
            r.is_some_and(|r| r.phase() == RecoveryPhase::Installing)
        };
        let deadline = w.now() + Duration::from_secs(20);
        let by = loop {
            if let Some(&n) = left.iter().find(|n| installs(&w, **n)) {
                break n;
            }
            assert!(w.now() < deadline, "seed {seed}: no recovery");
            run_for(&mut w, &shared, 1);
        };
        // The other hears from the recoverer once it is no more.
        let out = left.iter().copied().find(|&n| n != by).unwrap();
        w.cut(by, out);
        run_for(&mut w, &shared, 100);
        w.crash(by);
        run_for(&mut w, &shared, 100);
        let late = raft(&w, out).epoch() == 0;
        w.heal();
        w.restart(by, |a, r| a.reboot(r));
        run_for(&mut w, &shared, 10_000);
        let c = shared.config.borrow().record.clone();
        check_end(&w, &shared);
        for &n in &left {
            assert_eq!(raft(&w, n).epoch(), c.epoch, "seed {seed}: node {n}");
        }
        // The recoverer reached nobody else either if it took another recovery.
        joined += usize::from(late && c.epoch == 1);
        let l = leader(&w).expect("a leader");
        assert_eq!(raft(&w, out).membership(), raft(&w, l).membership());
    }
    assert!(joined >= 19, "{joined}");
}
