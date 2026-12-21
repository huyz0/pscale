//! One scenario per rule: AC-2 to AC-6.

mod common;

use std::collections::BTreeSet;

use bytes::Bytes;
use common::{Cluster, Faults, deliver_only, set};
use pscale_raft::{Body, ProposeError, ReadError, Role};

// ---- AC-2 ----------------------------------------------------------------------------

#[test]
fn six_voters_commit_on_four_durable_copies_never_three() {
    let mut c = Cluster::new(6, 1, Faults::none());
    let l = c.elect();
    let (_, idx) = c.raft_mut(l).propose(Bytes::from_static(b"x")).unwrap();
    deliver_only(&mut c);
    let others: Vec<u64> = (1..=6).filter(|&n| n != l).collect();
    // The leader and two followers durable: three copies.
    c.durable(l);
    c.durable(others[0]);
    c.durable(others[1]);
    deliver_only(&mut c);
    assert!(
        c.raft(l).commit() < idx,
        "three copies of six do not commit"
    );
    c.durable(others[2]);
    deliver_only(&mut c);
    assert!(c.raft(l).commit() >= idx, "four copies commit");
}

#[test]
fn the_leader_counts_its_own_copy_only_once_durable() {
    let mut c = Cluster::new(6, 2, Faults::none());
    let l = c.elect();
    let (_, idx) = c.raft_mut(l).propose(Bytes::from_static(b"x")).unwrap();
    deliver_only(&mut c);
    for n in (1..=6).filter(|&n| n != l).take(3) {
        c.durable(n);
    }
    deliver_only(&mut c);
    assert!(
        c.raft(l).commit() < idx,
        "three followers without the leader's disk"
    );
    c.durable(l);
    deliver_only(&mut c);
    assert!(c.raft(l).commit() >= idx);
}

#[test]
fn a_follower_acknowledges_only_persisted_entries() {
    let mut c = Cluster::new(3, 3, Faults::none());
    let l = c.elect();
    let f = (1..=3).find(|&n| n != l).unwrap();
    c.raft_mut(l).propose(Bytes::from_static(b"x")).unwrap();
    deliver_only(&mut c);
    // Nothing durable at f: no append response from it with the new index is out.
    assert!(
        !c.net
            .iter()
            .any(|m| m.from == f && matches!(m.body, Body::AppendResp { reject: false, .. })),
        "no acknowledgement before persistence"
    );
    c.durable(f);
    assert!(
        c.net
            .iter()
            .any(|m| m.from == f && matches!(m.body, Body::AppendResp { reject: false, .. }))
    );
}

// ---- AC-3 ----------------------------------------------------------------------------

#[test]
fn a_node_partitioned_and_back_does_not_raise_the_term() {
    let mut c = Cluster::new(3, 4, Faults::none());
    let l = c.elect();
    let term = c.raft(l).term();
    let f = (1..=3).find(|&n| n != l).unwrap();
    for x in 1..=3 {
        if x != f {
            c.cut.insert((f, x));
            c.cut.insert((x, f));
        }
    }
    c.tick_all(200);
    assert_eq!(
        c.raft(f).term(),
        term,
        "pre-vote keeps the isolated node's term"
    );
    c.cut.clear();
    c.tick_all(50);
    assert_eq!(c.leader(), Some(l));
    assert_eq!(c.raft(l).term(), term, "the leader was not deposed");
}

#[test]
fn a_leader_without_a_quorum_steps_down_within_an_election_timeout() {
    let mut c = Cluster::new(3, 5, Faults::none());
    let l = c.elect();
    for x in 1..=3 {
        if x != l {
            c.cut.insert((l, x));
            c.cut.insert((x, l));
        }
    }
    let e = common::default_cfg(l).election_ticks as usize;
    let mut stepped = None;
    for t in 0..2 * e + 1 {
        c.raft_mut(l).tick();
        c.quiesce();
        if c.raft(l).role() != Role::Leader {
            stepped = Some(t);
            break;
        }
    }
    let t = stepped.expect("the isolated leader steps down");
    assert!(t <= 2 * e, "within two check periods: {t}");
}

#[test]
fn oq35_timings_are_the_defaults() {
    let c = pscale_raft::Config::new(1, 1);
    // A 10 ms tick: election [1.05 s, 2.1 s), heartbeat 150 ms, lease 0.9 s.
    assert_eq!(
        (c.election_ticks, c.heartbeat_ticks, c.lease_ticks),
        (105, 15, 90)
    );
    assert!(c.validate().is_ok());
    let mut bad = c.clone();
    bad.lease_ticks = 105;
    assert!(
        bad.validate().is_err(),
        "a lease must end before an election"
    );
    let mut bad = c.clone();
    bad.heartbeat_ticks = 200;
    assert!(bad.validate().is_err());
    let mut bad = c;
    bad.max_inflight = 0;
    assert!(bad.validate().is_err());
}

// ---- AC-4 ----------------------------------------------------------------------------

#[test]
fn a_learner_catches_up_without_voting_and_is_promoted_through_joint() {
    let mut c = Cluster::new(4, 6, Faults::none());
    // Start with voters 1..3 and node 4 a learner.
    let l = c.elect();
    c.raft_mut(l)
        .change_membership(set(&[1, 2, 3]), set(&[4]))
        .ok();
    c.quiesce();
    c.tick_all(5);
    let l = c.elect();
    assert!(
        c.cas_log.iter().filter(|&&(_, ok)| ok).count() >= 2,
        "joint in and out, both CASed"
    );
    let m = c.raft(l).membership().clone();
    assert_eq!(m.voters, set(&[1, 2, 3]));
    assert_eq!(m.learners, set(&[4]));
    for _ in 0..3 {
        c.raft_mut(l).propose(Bytes::from_static(b"d")).unwrap();
    }
    c.quiesce();
    c.tick_all(5);
    assert_eq!(
        c.raft(4).commit(),
        c.raft(l).commit(),
        "the learner caught up"
    );
    assert!(!c.raft(l).membership().is_voter(4));

    let cas_before = c.cas_log.len();
    c.raft_mut(l)
        .change_membership(set(&[1, 2, 3, 4]), set(&[]))
        .unwrap();
    assert_eq!(
        c.raft_mut(l).change_membership(set(&[1, 2]), set(&[])),
        Err(ProposeError::ChangeInProgress),
        "one change at a time"
    );
    c.flush_ready();
    // The first CAS names the joint configuration.
    assert_eq!(c.record.outgoing, set(&[1, 2, 3]));
    assert_eq!(c.record.voters, set(&[1, 2, 3, 4]));
    c.quiesce();
    c.tick_all(3);
    let m = c.raft(l).membership();
    assert_eq!(m.voters, set(&[1, 2, 3, 4]));
    assert!(!m.is_joint(), "left joint");
    assert!(
        c.record.outgoing.is_empty(),
        "the second CAS names the new set"
    );
    assert_eq!(
        c.cas_log.len() - cas_before,
        2,
        "two CASes for a voter change"
    );
}

#[test]
fn joint_commits_need_a_majority_of_both_sets() {
    let m = pscale_raft::Membership {
        voters: set(&[4, 5, 6]),
        outgoing: set(&[1, 2, 3]),
        learners: set(&[]),
    };
    // A majority of the new set alone.
    assert!(!m.is_quorum(|n| [4, 5].contains(&n)));
    // Of the old alone.
    assert!(!m.is_quorum(|n| [1, 2].contains(&n)));
    assert!(m.is_quorum(|n| [1, 2, 4, 5].contains(&n)));
    let matched = |n: u64| match n {
        1 | 2 => 10,
        4 | 5 => 7,
        _ => 0,
    };
    assert_eq!(m.quorum_index(matched), 7);
}

#[test]
fn a_refused_cas_abandons_the_change_and_the_leader_steps_down() {
    let mut c = Cluster::new(3, 7, Faults::none());
    let l = c.elect();
    let last = c.raft(l).last_index();
    // Another writer moved the record to a newer epoch.
    c.record.epoch = 9;
    c.raft_mut(l)
        .change_membership(set(&[1, 2]), set(&[]))
        .unwrap();
    c.flush_ready();
    assert_eq!(c.cas_log.last(), Some(&(l, false)));
    assert_ne!(c.raft(l).role(), Role::Leader);
    assert_eq!(c.raft(l).last_index(), last, "no config entry was proposed");
}

#[test]
fn a_removed_leader_steps_down_after_leaving_joint() {
    let mut c = Cluster::new(4, 8, Faults::none());
    let l = c.elect();
    let rest: BTreeSet<u64> = (1..=4).filter(|&n| n != l).collect();
    c.raft_mut(l)
        .change_membership(rest.clone(), set(&[]))
        .unwrap();
    c.quiesce();
    c.tick_all(3);
    assert_ne!(c.raft(l).role(), Role::Leader);
    let nl = c.elect();
    assert!(rest.contains(&nl));
    assert_eq!(c.raft(nl).membership().voters, rest);
}

#[test]
fn a_refused_leave_cas_does_not_leave_the_group_joint() {
    let mut c = Cluster::new(4, 8, Faults::none());
    let l = c.elect();
    let rest: BTreeSet<u64> = (1..=4).filter(|&n| n != l).collect();
    c.raft_mut(l)
        .change_membership(rest.clone(), set(&[]))
        .unwrap();
    c.flush_ready();
    // The enter CAS went through; the leave CAS is refused and the leader steps down.
    c.refuse_cas = 1;
    c.quiesce();
    assert_eq!(c.cas_log.last(), Some(&(l, false)));
    assert!(c.record.outgoing.contains(&l), "the record is joint");
    for _ in 0..50 {
        c.tick_all(10);
        if c.record.outgoing.is_empty() {
            break;
        }
    }
    let nl = c.elect();
    let m = c.raft(nl).membership().clone();
    assert!(!m.is_joint(), "still joint: {m:?}");
    assert_eq!(m.voters, rest);
    assert_eq!(c.record.voters, rest);
    assert!(c.record.outgoing.is_empty());
}

#[test]
fn bad_membership_requests_are_refused() {
    let mut c = Cluster::new(3, 9, Faults::none());
    let l = c.elect();
    assert_eq!(
        c.raft_mut(l).change_membership(set(&[]), set(&[])),
        Err(ProposeError::Invalid)
    );
    assert_eq!(
        c.raft_mut(l).change_membership(set(&[1, 2]), set(&[2])),
        Err(ProposeError::Invalid)
    );
    let f = (1..=3).find(|&n| n != l).unwrap();
    assert!(matches!(
        c.raft_mut(f).change_membership(set(&[1]), set(&[])),
        Err(ProposeError::NotLeader(_))
    ));
}

// ---- AC-5 ----------------------------------------------------------------------------

#[test]
fn leader_transfer_hands_over_and_refuses_proposals_meanwhile() {
    let mut c = Cluster::new(3, 10, Faults::none());
    let l = c.elect();
    let t = (1..=3).find(|&n| n != l).unwrap();
    // Make t lag: an entry it has not seen.
    c.cut.insert((l, t));
    c.raft_mut(l).propose(Bytes::from_static(b"a")).unwrap();
    c.quiesce();
    c.cut.clear();
    c.raft_mut(l).transfer_leader(t).unwrap();
    assert!(c.raft(l).transferring());
    assert_eq!(
        c.raft_mut(l).propose(Bytes::from_static(b"b")),
        Err(ProposeError::Transferring)
    );
    assert!(!c.raft(l).has_lease(), "lease reads stop at once");
    c.tick_all(10);
    assert_eq!(c.leader(), Some(t));
    assert_eq!(
        c.raft_mut(l).transfer_leader(l),
        Err(ProposeError::NotLeader(Some(t)))
    );
}

#[test]
fn a_transfer_that_cannot_finish_is_abandoned() {
    let mut c = Cluster::new(3, 11, Faults::none());
    let l = c.elect();
    let t = (1..=3).find(|&n| n != l).unwrap();
    assert_eq!(c.raft_mut(l).transfer_leader(l), Err(ProposeError::Invalid));
    assert_eq!(
        c.raft_mut(l).transfer_leader(99),
        Err(ProposeError::Invalid)
    );
    c.cut.insert((l, t));
    c.cut.insert((t, l));
    c.raft_mut(l).propose(Bytes::from_static(b"a")).unwrap();
    c.quiesce();
    c.raft_mut(l).transfer_leader(t).unwrap();
    let e = common::default_cfg(l).election_ticks as usize;
    for _ in 0..2 * e {
        c.raft_mut(l).tick();
        c.quiesce();
    }
    assert!(!c.raft(l).transferring());
    assert_eq!(c.raft(l).role(), Role::Leader);
    assert!(c.raft_mut(l).propose(Bytes::from_static(b"b")).is_ok());
}

#[test]
fn a_leader_that_sent_timeout_now_holds_no_lease_for_the_rest_of_its_term() {
    let mut c = Cluster::new(3, 12, Faults::none());
    let l = c.elect();
    c.tick_all(4);
    assert!(c.raft(l).has_lease());
    let t = (1..=3).find(|&n| n != l).unwrap();
    c.raft_mut(l).transfer_leader(t).unwrap();
    c.flush_ready();
    let i = c
        .net
        .iter()
        .position(|m| matches!(m.body, Body::TimeoutNow))
        .expect("the target is caught up");
    // The TimeoutNow is delayed past the transfer's abandonment.
    let late = c.net.swap_remove(i);
    let e = common::default_cfg(l).election_ticks as usize;
    for _ in 0..2 * e {
        c.raft_mut(l).tick();
        c.quiesce();
    }
    assert!(!c.raft(l).transferring());
    assert_eq!(c.raft(l).role(), Role::Leader);
    assert!(!c.raft(l).has_lease(), "a late TimeoutNow bypasses leases");
    assert_eq!(c.raft_mut(l).read_lease(9), Err(ReadError::NoLease));
    c.net.push(late);
    c.quiesce();
    assert_eq!(c.raft(t).role(), Role::Leader);
}

// ---- AC-6 ----------------------------------------------------------------------------

#[test]
fn read_index_waits_for_a_quorum_and_lease_reads_only_inside_the_lease() {
    let mut c = Cluster::new(3, 12, Faults::none());
    let l = c.elect();
    let others: Vec<u64> = (1..=3).filter(|&n| n != l).collect();
    for &o in &others {
        c.cut.insert((l, o));
        c.cut.insert((o, l));
    }
    c.raft_mut(l).read_index(7).unwrap();
    c.quiesce();
    assert!(c.reads.is_empty(), "no quorum confirmed yet");
    c.cut.clear();
    c.tick_all(4);
    assert!(
        c.reads.contains(&(l, 7)),
        "served once a quorum answers: {:?}",
        c.reads
    );
    c.raft_mut(l).read_index(8).unwrap();
    assert!(!c.reads.contains(&(l, 8)));
    c.quiesce();
    assert!(c.reads.contains(&(l, 8)));

    // The lease: valid after acknowledged heartbeats, gone after lease_ticks of silence.
    c.tick_all(4);
    assert!(c.raft(l).has_lease());
    assert!(c.raft_mut(l).read_lease(9).is_ok());
    for &o in &others {
        c.cut.insert((l, o));
        c.cut.insert((o, l));
    }
    let lease = common::default_cfg(l).lease_ticks as usize;
    for _ in 0..lease + 1 {
        c.raft_mut(l).tick();
        c.quiesce();
    }
    assert_eq!(c.raft_mut(l).read_lease(10), Err(ReadError::NoLease));
    assert!(matches!(
        c.raft_mut(others[0]).read_lease(1),
        Err(ReadError::NotLeader(_))
    ));
    assert!(matches!(
        c.raft_mut(others[0]).read_index(1),
        Err(ReadError::NotLeader(_))
    ));
}

#[test]
fn the_old_leaders_lease_ends_before_a_new_leader_is_elected() {
    for seed in 0..50 {
        let mut c = Cluster::new(3, 100 + seed, Faults::none());
        let l = c.elect();
        c.tick_all(4);
        assert!(c.raft(l).has_lease());
        for x in 1..=3 {
            if x != l {
                c.cut.insert((l, x));
                c.cut.insert((x, l));
            }
        }
        for _ in 0..1000 {
            c.tick_all(1);
            let others = (1..=3).filter(|&n| n != l);
            if others.into_iter().any(|n| c.raft(n).role() == Role::Leader) {
                assert!(
                    !c.raft(l).has_lease(),
                    "seed {seed}: two leaders could serve reads"
                );
                break;
            }
        }
    }
}

#[test]
fn a_restarted_voter_does_not_break_the_lease_it_acknowledged() {
    // The leader keeps `a` and loses `b`; `a` crashes late and restarts with no leader known.
    // Granting `b` its vote at once would elect `b` inside the old leader's lease.
    for seed in 0..100 {
        let mut c = Cluster::new(3, 300 + seed, Faults::none());
        let l = c.elect();
        c.tick_all(4);
        let others: Vec<u64> = (1..=3).filter(|&n| n != l).collect();
        let (a, b) = (others[0], others[1]);
        c.cut.insert((l, b));
        c.cut.insert((b, l));
        let crash_at = 10 + seed % 15;
        for t in 0..400 {
            if t == crash_at {
                c.crash(a);
                c.restart(a);
                // The leader's heartbeats to `a` are lost from now on.
                c.cut.insert((l, a));
            }
            c.tick_all(1);
            if c.raft(b).role() == Role::Leader {
                assert!(
                    !c.raft(l).has_lease(),
                    "seed {seed}: elected inside the old leader's lease"
                );
                break;
            }
        }
    }
}
