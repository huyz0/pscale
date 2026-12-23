//! The client API's refusals and accounting on a one-voter leader: one membership change at a
//! time, the voter cap's edge, the uncommitted count of a config entry, and transfer targets.

mod common;

use std::collections::BTreeSet;

use common::set;
use pscale_raft::{Membership, ProposeError, Raft, Role};
use pscale_sim::Entropy;

fn leader_with(m: Membership) -> Raft {
    let mut r = Raft::new(common::default_cfg(1), m, 0, Entropy::new(3)).unwrap();
    for _ in 0..60 {
        r.tick();
        settle(&mut r);
    }
    assert_eq!(r.role(), Role::Leader);
    r
}

/// Persists whatever the leader asks, without answering a CAS.
fn settle(r: &mut Raft) -> Option<pscale_raft::ConfigRecord> {
    let rd = r.ready();
    let cas = rd.cas.clone();
    if let Some((t, i)) = rd.last_entry() {
        r.persisted(t, i);
    }
    r.recycle(rd);
    cas
}

#[test]
fn a_change_waits_for_the_previous_entry_to_commit_and_counts_its_bytes() {
    let mut m = Membership::new([1]);
    m.learners.insert(2);
    let mut r = leader_with(m);
    // A learner-only change: one entry, never joint.
    r.change_membership(set(&[1]), set(&[2, 3])).unwrap();
    assert!(settle(&mut r).is_some(), "the record is CASed first");
    let before = r.uncommitted_bytes();
    let term = r.term();
    r.cas_done(term, true);
    assert_eq!(
        r.uncommitted_bytes(),
        before + 32,
        "an empty config entry counts 32"
    );
    // Proposed, not yet durable: another change must wait.
    assert_eq!(
        r.change_membership(set(&[1]), set(&[2])),
        Err(ProposeError::ChangeInProgress)
    );
    settle(&mut r);
    settle(&mut r);
    assert_eq!(r.membership().learners, set(&[2, 3]));
    assert!(r.change_membership(set(&[1]), set(&[2])).is_ok());
}

#[test]
fn exactly_max_voters_is_a_valid_target() {
    let mut r = leader_with(Membership::new([1]));
    let voters: BTreeSet<u64> = (1..=pscale_raft::MAX_VOTERS as u64).collect();
    assert_eq!(r.change_membership(voters, BTreeSet::new()), Ok(()));
}

#[test]
fn leadership_goes_only_to_another_voter_this_leader_tracks() {
    let mut m = Membership::new([1, 2]);
    m.learners.insert(3);
    let mut r = Raft::new(common::default_cfg(1), m, 0, Entropy::new(5)).unwrap();
    // Win the election by hand: vote from 2.
    for _ in 0..60 {
        r.tick();
        let rd = r.ready();
        let asks: Vec<_> = rd
            .messages
            .iter()
            .chain(&rd.persisted_messages)
            .filter(|m| {
                matches!(
                    m.body,
                    pscale_raft::Body::PreVote { .. } | pscale_raft::Body::Vote { .. }
                )
            })
            .cloned()
            .collect();
        if let Some((t, i)) = rd.last_entry() {
            r.persisted(t, i);
        }
        r.recycle(rd);
        for a in asks {
            let granted = pscale_raft::Message {
                from: 2,
                to: 1,
                term: a.term,
                epoch: 0,
                body: match a.body {
                    pscale_raft::Body::PreVote { .. } => {
                        pscale_raft::Body::PreVoteResp { granted: true }
                    }
                    _ => pscale_raft::Body::VoteResp { granted: true },
                },
            };
            r.step(granted);
        }
        if r.role() == Role::Leader {
            break;
        }
    }
    assert_eq!(r.role(), Role::Leader);
    assert_eq!(r.transfer_leader(1), Err(ProposeError::Invalid), "itself");
    assert_eq!(
        r.transfer_leader(3),
        Err(ProposeError::Invalid),
        "a learner"
    );
    assert_eq!(
        r.transfer_leader(9),
        Err(ProposeError::Invalid),
        "a stranger"
    );
    assert_eq!(r.transfer_leader(2), Ok(()));
}

/// What was asked of the config record in an earlier term says nothing of the leader of this one.
#[test]
fn a_record_that_is_over_ends_the_leadership_of_its_term_alone() {
    let mut c = common::Cluster::new(3, 1, common::Faults::none());
    let l = c.elect();
    c.quiesce();
    let term = c.raft(l).term();
    c.raft_mut(l).superseded(term - 1);
    assert_eq!(c.raft(l).role(), Role::Leader);
    let other = 1 + l % 3;
    assert_eq!(
        (c.raft(other).term(), c.raft(other).leader()),
        (term, Some(l))
    );
    c.raft_mut(other).superseded(term);
    assert_eq!(c.raft(other).leader(), Some(l), "it leads nothing");
    c.raft_mut(l).superseded(term);
    assert_eq!(c.raft(l).role(), Role::Follower);
}
