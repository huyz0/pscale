//! AC-7 and AC-8 with the production default, check-quorum on: a survivor that still hears
//! its leader is not willing, and recovery completes once the lease has run out on its
//! side; a recoverer that gives up, or dies with survivors bound to it, leaves them to a second; and a
//! voter that a recovery left fenced gets back in.

mod common;

use bytes::Bytes;
use common::{Cluster, Faults};
use pscale_raft::{Body, GIVE_UP_RETRIES, Recoverer, RecoveryPhase};

/// Commits `n` entries, then loses the leader and two more: AZ plus one.
fn lose_az_plus_one(c: &mut Cluster, n: usize) -> Vec<u64> {
    let l = c.elect();
    for _ in 0..n {
        c.raft_mut(l).propose(Bytes::from_static(b"v")).unwrap();
    }
    c.quiesce();
    assert!(!c.acked.is_empty());
    let lost: Vec<u64> = std::iter::once(l)
        .chain((1..=6).filter(|&x| x != l).take(2))
        .collect();
    for &x in &lost {
        c.crash(x);
    }
    lost
}

/// Ticks nodes and recoverers together until `rid` is done or `limit` ticks pass.
fn run_until_done(c: &mut Cluster, rid: u64, limit: usize) {
    for _ in 0..limit {
        c.tick_all(1);
        c.quiesce();
        if c.recoverers[&rid].phase() == RecoveryPhase::Done {
            return;
        }
    }
}

fn assert_acked_survive(c: &Cluster, lost: &[u64]) {
    let nl = c.leader().expect("the recovery installed a leader");
    assert!(!lost.contains(&nl));
    for (i, (t, d)) in &c.acked {
        let e = c.raft(nl).entry(*i).expect("acked entry survives");
        assert_eq!((&e.term, &e.data), (t, d));
    }
}

#[test]
fn az_plus_one_recovers_once_the_survivors_stop_hearing_the_leader() {
    let mut c = Cluster::with_cfg(6, 31, Faults::none(), common::default_cfg);
    let lost = lose_az_plus_one(&mut c, 5);
    // Started at once: every survivor heard the leader within its election timeout.
    c.recover(100);
    c.quiesce();
    assert_eq!(c.recoverers[&100].phase(), RecoveryPhase::Asking);
    assert_eq!(
        c.record.claimed, 0,
        "claimed while the voters heard a leader"
    );
    run_until_done(&mut c, 100, 300);
    assert_eq!(c.recoverers[&100].phase(), RecoveryPhase::Done);
    assert_eq!(c.record.epoch, 1);
    assert_eq!(c.record.voters.len(), 3);
    assert_acked_survive(&c, &lost);
    // The new configuration commits on 2 of 3 once its lease wait is over.
    c.tick_all(20);
    let nl = c.leader().unwrap();
    let (_, idx) = c
        .raft_mut(nl)
        .propose(Bytes::from_static(b"after"))
        .unwrap();
    c.quiesce();
    assert!(c.raft(nl).commit() >= idx);
}

#[test]
fn a_recoverer_that_gives_up_under_the_lease_leaves_the_survivors_to_a_second() {
    let mut c = Cluster::with_cfg(6, 32, Faults::none(), common::default_cfg);
    let lost = lose_az_plus_one(&mut c, 3);
    // Retrying every tick, it gives up well inside the survivors' election timeout.
    let r = Recoverer::new(100, c.record.clone(), 0, 1);
    c.add_recoverer(100, r);
    for _ in 0..=GIVE_UP_RETRIES as usize + 1 {
        c.tick_all(1);
        c.quiesce();
    }
    assert_eq!(c.recoverers[&100].phase(), RecoveryPhase::Abandoned);
    assert_eq!(c.record.epoch, 0);
    c.recover(101);
    run_until_done(&mut c, 101, 300);
    assert_eq!(c.recoverers[&101].phase(), RecoveryPhase::Done);
    assert_eq!(c.record.epoch, 1, "the second run installs the first epoch");
    assert_acked_survive(&c, &lost);
}

#[test]
fn a_recoverer_that_dies_after_the_promises_leaves_them_to_a_second() {
    let mut c = Cluster::with_cfg(6, 33, Faults::none(), common::default_cfg);
    let lost = lose_az_plus_one(&mut c, 3);
    // Past the lease: the survivors promise to 100, which dies before any adoption lands.
    c.tick_all(25);
    c.recover(100);
    // Message by message, so that it stops the moment the adoption is sent.
    for _ in 0..1000 {
        if c.recoverers[&100].phase() == RecoveryPhase::Adopting {
            break;
        }
        c.flush_ready();
        for id in 1..=6 {
            while c.durable(id) {}
        }
        if c.net.is_empty() {
            c.recoverers.get_mut(&100).unwrap().tick();
            let r = c.recoverers.get_mut(&100).unwrap();
            let msgs = r.take_messages();
            assert!(!msgs.is_empty() || r.phase() != RecoveryPhase::Abandoned);
            c.net.extend(msgs);
        } else {
            c.deliver(0);
        }
    }
    assert_eq!(c.recoverers[&100].phase(), RecoveryPhase::Adopting);
    c.recoverers.remove(&100);
    c.net.retain(|m| m.from != 100 && m.to != 100);
    c.recover(101);
    run_until_done(&mut c, 101, 300);
    assert_eq!(c.recoverers[&101].phase(), RecoveryPhase::Done);
    // Epoch 1 stays claimed for nothing.
    assert_eq!(c.record.epoch, 2);
    assert_acked_survive(&c, &lost);
}

#[test]
fn a_long_gathering_wait_is_not_cut_short_by_the_give_up_count() {
    let mut c = Cluster::with_cfg(6, 34, Faults::none(), common::default_cfg);
    let lost = lose_az_plus_one(&mut c, 2);
    c.tick_all(25);
    // Three survivors answer, never all six: it waits out the full gathering time, which is
    // longer than the resends' give-up count.
    let gather = 3 * GIVE_UP_RETRIES;
    let r = Recoverer::new(100, c.record.clone(), gather, 1);
    c.add_recoverer(100, r);
    run_until_done(&mut c, 100, 300);
    assert_eq!(c.recoverers[&100].phase(), RecoveryPhase::Done);
    assert_acked_survive(&c, &lost);
}

/// What a claim is for. Three of six are left and all three are needed; one has adopted a dead
/// recoverer's choice, and one is bound to another dead one. Without a later epoch neither could
/// promise what a third needs.
#[test]
fn survivors_that_dead_recoverers_left_bound_promise_the_next() {
    let mut c = Cluster::with_cfg(6, 35, Faults::none(), common::default_cfg);
    let lost = lose_az_plus_one(&mut c, 3);
    c.tick_all(25);
    let left: Vec<u64> = (1..=6).filter(|x| !lost.contains(x)).collect();
    for (rid, stop) in [(100, left[0]), (101, left[1])] {
        c.recover(rid);
        // It ends once `stop` has adopted: the others never hear of its choice.
        for _ in 0..200 {
            c.tick_recoverers();
            c.net
                .retain(|m| !matches!(m.body, Body::Adopt { .. }) || m.to == stop);
            for m in &mut c.net {
                if let Body::AdoptFrom { targets, .. } = &mut m.body {
                    targets.retain(|t| t.0 == stop);
                }
            }
            c.quiesce();
            if c.recoverers[&rid].phase() == RecoveryPhase::Adopting {
                c.tick_recoverers();
                break;
            }
        }
        assert_eq!(c.recoverers[&rid].phase(), RecoveryPhase::Adopting);
        c.recoverers.remove(&rid);
        assert_eq!(c.record.epoch, 0);
    }
    assert_eq!(c.record.claimed, 2);
    c.recover(102);
    run_until_done(&mut c, 102, 300);
    assert_eq!(c.recoverers[&102].phase(), RecoveryPhase::Done);
    assert_eq!((c.record.epoch, c.record.voters.len()), (3, 3));
    assert_acked_survive(&c, &lost);
}

/// A recovery that ended after one promise leaves that voter fenced beside a working leader. It
/// asks for one itself, and the others agree though they hear their leader.
#[test]
fn a_fenced_voter_of_a_working_group_gets_back_in() {
    let mut c = Cluster::with_cfg(3, 36, Faults::none(), common::default_cfg);
    let l = c.elect();
    c.raft_mut(l).propose(Bytes::from_static(b"v")).unwrap();
    c.quiesce();
    let f = (1..=3).find(|&n| n != l).unwrap();
    // Claimed, and only `f` was asked.
    let r = common::claimed(100, c.record.clone(), 0, 1);
    c.add_recoverer(100, r);
    c.recoverers.remove(&100);
    c.record.claimed = 1;
    c.net.retain(|m| m.to == f);
    c.quiesce();
    c.tick_all(50);
    c.quiesce();
    assert!(c.raft(f).fenced());
    assert_eq!(c.leader(), Some(l), "the group goes on without it");
    // One that does not say so gets nowhere.
    c.recover(100);
    run_until_done(&mut c, 100, 50);
    assert_ne!(c.recoverers[&100].phase(), RecoveryPhase::Done);
    c.recoverers.remove(&100);
    let r = Recoverer::new(100, c.record.clone(), 5, 10).fenced();
    c.add_recoverer(100, r);
    run_until_done(&mut c, 100, 100);
    assert_eq!(c.recoverers[&100].phase(), RecoveryPhase::Done);
    assert!((1..=3).all(|n| !c.raft(n).fenced()));
    assert_eq!((c.record.epoch, c.record.voters.len()), (2, 3));
    assert_acked_survive(&c, &[]);
}
