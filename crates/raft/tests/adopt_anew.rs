//! A survivor so far behind that the log a recovery chose begins after its own ends: it takes over
//! where that log begins, and the recovery goes on.

mod common;

use common::{Cluster, Faults};
use pscale_raft::{Body, RecoveryPhase};

const RECOVERER: u64 = 100;

/// Six voters, one of which lacks what the others have dropped; then three are lost.
fn far_behind(seed: u64) -> (Cluster, u64) {
    let mut c = Cluster::with_cfg(6, seed, Faults::none(), common::no_check_quorum);
    let l = c.elect();
    let s = (1..=6).find(|&n| n != l).unwrap();
    c.propose();
    c.quiesce();
    c.crash(s);
    for i in 0..6 {
        c.propose();
        c.quiesce();
        if i == 3 {
            c.tick_all(20);
            c.quiesce();
            (1..=6).filter(|&n| n != s).for_each(|n| c.purge(n));
        }
    }
    let others = (1..=6).filter(|&n| n != l && n != s).take(2);
    others.chain([l]).for_each(|n| c.crash(n));
    c.restart(s);
    c.recover(RECOVERER);
    (c, s)
}

fn recovered(c: &mut Cluster) {
    for _ in 0..200 {
        c.tick_recoverers();
        c.quiesce();
        if c.recoverers[&RECOVERER].phase() == RecoveryPhase::Done {
            return;
        }
    }
    panic!("{:?}", c.recoverers[&RECOVERER].phase());
}

/// Its log is the leader's, from where that one begins, and it counts for a commit.
fn holds_all(c: &mut Cluster, s: u64) {
    c.tick_all(20);
    let l = c.leader().expect("a leader");
    assert!(c.propose());
    c.quiesce();
    let (leader, log) = (c.raft(l), c.raft(s));
    assert_eq!(log.last_index(), leader.last_index());
    assert_eq!(leader.commit(), leader.last_index());
    assert!(log.first_index() > 3);
    for i in log.first_index().max(leader.first_index())..=log.last_index() {
        assert_eq!(log.entry(i), leader.entry(i));
    }
}

#[test]
fn a_survivor_behind_the_chosen_logs_start_adopts_it() {
    let (mut c, s) = far_behind(60);
    recovered(&mut c);
    assert_eq!(c.record.voters.len(), 3);
    assert!(c.resets >= 1);
    holds_all(&mut c, s);
    c.crash(s);
    c.restart(s);
    holds_all(&mut c, s);
}

/// Delivers until the adoption is with `s` and written nowhere yet.
fn until_adopted(c: &mut Cluster, s: u64) {
    for _ in 0..10_000 {
        c.flush_ready();
        if let Some(i) = c
            .net
            .iter()
            .position(|m| m.to == s && matches!(m.body, Body::Adopt { .. }))
        {
            c.deliver(i);
            assert!(c.raft(s).first_index() > 3, "it begins anew");
            c.flush_ready();
            return;
        }
        if c.net.is_empty() {
            c.tick_recoverers();
            (1..=6).for_each(|n| while c.durable(n) {});
        } else {
            c.deliver(0);
        }
    }
    panic!("no adoption");
}

#[test]
fn a_crash_before_the_adoption_is_written_leaves_the_old_log_and_after_it_the_new() {
    for written in [false, true] {
        let (mut c, s) = far_behind(61);
        let old = c.raft(s).last_index();
        until_adopted(&mut c, s);
        while written && c.durable(s) {}
        c.crash(s);
        c.restart(s);
        let log = c.raft(s);
        assert_eq!(log.first_index() > 3, written);
        assert_eq!(log.last_index() > old, written);
        assert_eq!(log.promised(), 1);
        recovered(&mut c);
        holds_all(&mut c, s);
    }
}

/// The recovery dies after the adoption. As many have promised by then that no quorum is left to elect
/// a leader, who could free them: the next recovery takes the log that began anew for what it is.
#[test]
fn the_next_recovery_goes_on_with_a_log_that_began_anew() {
    let (mut c, s) = far_behind(62);
    until_adopted(&mut c, s);
    while c.durable(s) {}
    c.recoverers.clear();
    c.net.clear();
    let down = |c: &Cluster, n: u64| c.nodes[&n].raft.is_none();
    (1..=6).for_each(|n| {
        if down(&c, n) {
            c.restart(n)
        }
    });
    assert_eq!((1..=6).filter(|&n| c.raft(n).promised() > 0).count(), 3);
    // The record names its claim, so that this one is of the epoch after.
    c.record.claimed = 1;
    c.recover(RECOVERER);
    recovered(&mut c);
    assert_eq!((c.record.epoch, c.record.voters.len()), (2, 6));
    holds_all(&mut c, s);
}
