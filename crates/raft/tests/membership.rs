//! One scenario per rule of AC-4: joint consensus, learners and the config-record CAS.

mod common;

use std::collections::BTreeSet;

use bytes::Bytes;
use common::{Cluster, Faults, set};
use pscale_raft::{ProposeError, Role};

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
fn an_answer_to_an_earlier_leaderships_cas_is_ignored() {
    let mut c = Cluster::new(4, 8, Faults::none());
    let l = c.elect();
    let others: Vec<u64> = (1..=4).filter(|&n| n != l).collect();
    // Term A: a change whose CAS answer is delayed.
    c.raft_mut(l)
        .change_membership(others.iter().copied().collect(), set(&[]))
        .unwrap();
    let rd = c.raft_mut(l).ready();
    let stale = rd.cas.clone().expect("the record is CASed first");
    c.net.extend(rd.messages);
    // Leadership goes away and comes back.
    c.raft_mut(l).transfer_leader(others[0]).unwrap();
    c.quiesce();
    c.tick_all(30);
    c.raft_mut(others[0]).transfer_leader(l).unwrap();
    c.quiesce();
    c.tick_all(30);
    assert_eq!(c.raft(l).role(), Role::Leader);
    assert!(c.raft(l).term() > stale.term);
    // Term B: another change, its own CAS not answered yet.
    c.raft_mut(l)
        .change_membership(set(&[l, others[1], others[2]]), set(&[]))
        .unwrap();
    let rd = c.raft_mut(l).ready();
    assert!(rd.cas.is_some());
    c.net.extend(rd.messages);
    let last = c.raft(l).last_index();
    c.raft_mut(l).cas_done(stale.term, true);
    assert_eq!(
        c.raft(l).last_index(),
        last,
        "no config entry before its own CAS"
    );
    // Its own answer proceeds.
    let term = c.raft(l).term();
    c.raft_mut(l).cas_done(term, true);
    assert_eq!(c.raft(l).last_index(), last + 1);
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

/// A leader of voters 1 to 4 elected by hand, its no-op acknowledged by all.
fn hand_leader() -> pscale_raft::Raft {
    use pscale_raft::{Body, Config, Membership, Raft};
    let mut r = Raft::new(
        Config::new(1, 1),
        Membership::new(1..=4),
        0,
        pscale_sim::Entropy::new(1),
    )
    .unwrap();
    while r.role() != Role::PreCandidate {
        r.tick();
    }
    let t = r.term() + 1;
    for p in 2..=3 {
        r.step(msg(p, t, Body::PreVoteResp { granted: true }));
    }
    let t = r.term();
    for p in 2..=3 {
        r.step(msg(p, t, Body::VoteResp { granted: true }));
    }
    assert_eq!(r.role(), Role::Leader);
    persist(&mut r);
    let last = r.last_index();
    for p in 2..=4 {
        ack(&mut r, p, last);
    }
    r
}

fn msg(from: u64, term: u64, body: pscale_raft::Body) -> pscale_raft::Message {
    pscale_raft::Message {
        from,
        to: 1,
        term,
        epoch: 0,
        body,
    }
}

fn ack(r: &mut pscale_raft::Raft, from: u64, index: u64) {
    let t = r.term();
    r.step(msg(
        from,
        t,
        pscale_raft::Body::AppendResp {
            reject: false,
            index,
            ctx: 0,
        },
    ));
    persist(r);
}

/// Hands the ready back as durable, answering a config CAS with success.
fn persist(r: &mut pscale_raft::Raft) {
    let rd = r.ready();
    if let Some(rec) = &rd.cas {
        let term = rec.term;
        r.recycle(rd);
        r.cas_done(term, true);
        return persist(r);
    }
    let last = rd.last_entry();
    r.recycle(rd);
    if let Some((t, i)) = last {
        r.persisted(t, i);
        persist(r);
    }
}

#[test]
fn an_entry_the_new_voters_hold_commits_when_leaving_joint_commits() {
    // Voters 1..4 to {1, 2}. The leave entry and a data entry follow; node 2 holds both,
    // node 3 only the leave entry. Node 3's ack commits the leave entry, and the group is
    // {1, 2}, which already holds the data entry: it commits with no further message.
    let mut r = hand_leader();
    r.change_membership(set(&[1, 2]), BTreeSet::new()).unwrap();
    persist(&mut r);
    let enter = r.last_index();
    for p in 2..=4 {
        ack(&mut r, p, enter);
    }
    assert!(
        !r.membership().is_joint() || r.last_index() > enter,
        "leave proposed"
    );
    let leave = r.last_index();
    assert!(leave > enter);
    let (_, data) = r.propose(Bytes::from_static(b"d")).unwrap();
    persist(&mut r);
    ack(&mut r, 2, data);
    assert!(
        r.commit() < leave,
        "joint: the outgoing set has no quorum yet"
    );
    ack(&mut r, 3, leave);
    assert_eq!(r.membership().voters, set(&[1, 2]));
    assert_eq!(
        r.commit(),
        data,
        "the data entry commits with the leave entry"
    );
}

#[test]
fn a_transfer_survives_a_change_that_keeps_its_target_a_voter() {
    let mut c = Cluster::new(4, 12, Faults::none());
    let l = c.elect();
    c.quiesce();
    let others: Vec<u64> = (1..=4).filter(|&n| n != l).collect();
    let t = others[0];
    // The target is behind, so the transfer waits for it.
    c.cut.insert((l, t));
    c.cut.insert((t, l));
    c.raft_mut(l)
        .change_membership(set(&[l, t, others[1]]), set(&[]))
        .unwrap();
    c.flush_ready();
    c.raft_mut(l).transfer_leader(t).unwrap();
    let conf = c.raft(l).last_index();
    c.quiesce();
    assert!(c.raft(l).commit() >= conf, "the joint config applied");
    assert!(c.raft(l).transferring(), "its target is still a voter");
}
