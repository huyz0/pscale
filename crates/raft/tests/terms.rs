//! Term rules: a higher term that needs no answer, pre-votes at and above the current term,
//! a restarted node's refusal, a candidate hearing its term's leader, and what a stale
//! message gets back.

mod common;

use pscale_raft::{Body, HardState, Membership, Message, Raft, Role};
use pscale_sim::Entropy;

#[test]
fn a_higher_term_needing_no_answer_leaves_a_ready_of_the_hard_state_alone() {
    let hs = HardState {
        term: 1,
        membership: Membership::new([1, 2, 3]),
        ..HardState::default()
    };
    let mut r = Raft::restore(
        common::default_cfg(1),
        hs,
        0,
        0,
        Vec::new(),
        Entropy::new(1),
    )
    .unwrap();
    assert!(!r.has_ready());
    // A stale vote answer from a later term: this node adopts the term and answers nothing.
    r.step(Message {
        from: 2,
        to: 1,
        term: 5,
        epoch: 0,
        body: Body::VoteResp { granted: false },
    });
    assert!(r.has_ready(), "the new term must be persisted");
    let rd = r.ready();
    assert_eq!(rd.hard_state.map(|h| h.term), Some(5));
    assert!(rd.messages.is_empty() && rd.persisted_messages.is_empty() && rd.entries.is_empty());
}

fn at_term_five(vote: Option<u64>) -> Raft {
    let hs = HardState {
        term: 5,
        vote,
        membership: Membership::new([1, 2, 3]),
        ..HardState::default()
    };
    let mut cfg = common::default_cfg(1);
    cfg.check_quorum = false;
    Raft::restore(cfg, hs, 0, 0, Vec::new(), Entropy::new(1)).unwrap()
}

/// The pre-vote answer `r` gives `from` asking at `term` with an empty log.
fn pre_vote(r: &mut Raft, from: u64, term: u64) -> bool {
    r.step(Message {
        from,
        to: 1,
        term,
        epoch: 0,
        body: Body::PreVote {
            last_term: 0,
            last_index: 0,
        },
    });
    let rd = r.ready();
    let granted = rd
        .messages
        .iter()
        .find_map(|m| match m.body {
            Body::PreVoteResp { granted } if m.to == from => Some(granted),
            _ => None,
        })
        .expect("an answer");
    r.recycle(rd);
    granted
}

#[test]
fn a_pre_vote_at_the_current_term_is_granted_only_to_whom_a_vote_could_go() {
    // No vote and no leader in term 5: granted.
    assert!(pre_vote(&mut at_term_five(None), 3, 5));
    // Voted for 2 in term 5: 2 again yes, 3 no; a later term yes.
    let mut r = at_term_five(Some(2));
    assert!(pre_vote(&mut r, 2, 5));
    assert!(!pre_vote(&mut r, 3, 5));
    assert!(pre_vote(&mut r, 3, 6));
    // No vote, but a leader heard in term 5: no.
    let mut r = at_term_five(None);
    r.step(Message {
        from: 2,
        to: 1,
        term: 5,
        epoch: 0,
        body: Body::Append {
            prev_index: 0,
            prev_term: 0,
            entries: Vec::new().into(),
            commit: 0,
            ctx: 1,
        },
    });
    let rd = r.ready();
    r.recycle(rd);
    assert_eq!(r.leader(), Some(2));
    assert!(!pre_vote(&mut r, 3, 5));
}

#[test]
fn a_restarted_node_refuses_pre_votes_for_exactly_one_election_timeout() {
    let hs = HardState {
        term: 5,
        membership: Membership::new([1, 2, 3]),
        ..HardState::default()
    };
    let cfg = common::default_cfg(1);
    let et = cfg.election_ticks;
    let mut r = Raft::restore(cfg, hs, 0, 0, Vec::new(), Entropy::new(1)).unwrap();
    while r.now() < et - 1 {
        r.tick();
    }
    assert_eq!(r.role(), Role::Follower);
    let rd = r.ready();
    r.recycle(rd);
    r.step(Message {
        from: 3,
        to: 1,
        term: 6,
        epoch: 0,
        body: Body::PreVote {
            last_term: 0,
            last_index: 0,
        },
    });
    assert!(
        r.ready().messages.is_empty(),
        "still inside the restart lease"
    );
    r.tick();
    assert_eq!(r.role(), Role::Follower);
    assert!(
        pre_vote(&mut r, 3, 6),
        "the lease ends at one election timeout"
    );
}

#[test]
fn a_candidate_hearing_its_terms_leader_becomes_its_follower() {
    let mut r = at_term_five(None);
    while r.role() != Role::Candidate && r.role() != Role::PreCandidate {
        r.tick();
    }
    // Win the pre-vote, so it stands in a real election.
    if r.role() == Role::PreCandidate {
        let t = r.term() + 1;
        r.step(Message {
            from: 2,
            to: 1,
            term: t,
            epoch: 0,
            body: Body::PreVoteResp { granted: true },
        });
    }
    assert_eq!(r.role(), Role::Candidate);
    let t = r.term();
    r.step(Message {
        from: 3,
        to: 1,
        term: t,
        epoch: 0,
        body: Body::Append {
            prev_index: 0,
            prev_term: 0,
            entries: Vec::new().into(),
            commit: 0,
            ctx: 1,
        },
    });
    assert_eq!(r.role(), Role::Follower);
    assert_eq!(r.leader(), Some(3));
}

/// What `r` (at term 5) sends back for a message from node 2 at term 3.
fn answers_to_stale(r: &mut Raft, body: Body) -> Vec<Body> {
    r.step(Message {
        from: 2,
        to: 1,
        term: 3,
        epoch: 0,
        body,
    });
    let rd = r.ready();
    let out = rd
        .messages
        .iter()
        .inspect(|m| assert_eq!((m.to, m.term), (2, 5), "to the sender, at the newer term"))
        .map(|m| m.body.clone())
        .collect();
    r.recycle(rd);
    out
}

fn stale_append() -> Body {
    Body::Append {
        prev_index: 0,
        prev_term: 0,
        entries: std::sync::Arc::from([]),
        commit: 0,
        ctx: 7,
    }
}

#[test]
fn a_stale_pre_vote_is_refused_at_the_newer_term() {
    let got = answers_to_stale(
        &mut at_term_five(None),
        Body::PreVote {
            last_term: 0,
            last_index: 0,
        },
    );
    assert!(
        matches!(got[..], [Body::PreVoteResp { granted: false }]),
        "{got:?}"
    );
}

#[test]
fn a_deposed_leader_hears_the_newer_term_only_with_pre_vote_or_check_quorum() {
    let with = |pre_vote: bool, check_quorum: bool| {
        let hs = HardState {
            term: 5,
            membership: Membership::new([1, 2, 3]),
            ..HardState::default()
        };
        let mut cfg = common::default_cfg(1);
        cfg.pre_vote = pre_vote;
        cfg.check_quorum = check_quorum;
        let mut r = Raft::restore(cfg, hs, 0, 0, Vec::new(), Entropy::new(1)).unwrap();
        answers_to_stale(&mut r, stale_append())
    };
    // Plain Raft drops it: the old leader learns the term from the next election.
    assert!(with(false, false).is_empty());
    // With either, a partitioned leader that came back would otherwise never step down.
    for (p, c) in [(true, false), (false, true), (true, true)] {
        let got = with(p, c);
        assert!(
            matches!(
                got[..],
                [Body::AppendResp {
                    reject: true,
                    index: 0,
                    ctx: 7
                }]
            ),
            "pre_vote {p} check_quorum {c}: {got:?}"
        );
    }
}
