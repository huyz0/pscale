//! AC-7 and AC-8 with the production default, check-quorum on: a survivor that still hears
//! its leader refuses the promise, and recovery completes once the lease has run out on its
//! side; a recoverer that gives up, or dies bound to the survivors, leaves them to a second.

mod common;

use bytes::Bytes;
use common::{Cluster, Faults};
use pscale_raft::{GIVE_UP_RETRIES, Recoverer, RecoveryPhase};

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
    assert_eq!(c.recoverers[&100].phase(), RecoveryPhase::Promising);
    for s in (1..=6).filter(|x| !lost.contains(x)) {
        assert_eq!(
            c.raft(s).promised(),
            0,
            "{s} promised while it heard a leader"
        );
    }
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
        if c.recoverers[&100].phase() != RecoveryPhase::Promising {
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
    // No adoption landed, so the promises of epoch 1 rebind to the second run.
    assert_eq!(c.record.epoch, 1);
    assert_eq!(c.cas_log.iter().filter(|&&(w, _)| w == 100).count(), 0);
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
