//! Bounds and buffers: an undersized size hint, the uncommitted byte count, the voter cap,
//! recycled readies and what each of their fields asks of the driver, and a bound voter
//! refusing a racing recoverer.

mod common;

use std::collections::BTreeSet;

use bytes::Bytes;
use common::{Cluster, Faults};
use pscale_raft::{
    Body, ConfigRecord, Entry, EntryKind, HardState, Membership, Message, ProposeError, Raft,
    ReadState, Ready, Role,
};
use pscale_sim::Entropy;

fn msg(from: u64, to: u64, body: Body) -> Message {
    Message {
        from,
        to,
        term: 0,
        epoch: 0,
        body,
    }
}

fn single_leader(cfg: pscale_raft::Config) -> Raft {
    let mut r = Raft::new(cfg, Membership::new([1]), 0, Entropy::new(3)).unwrap();
    for _ in 0..60 {
        r.tick();
        let rd = r.ready();
        if let Some((t, i)) = rd.last_entry() {
            r.persisted(t, i);
        }
        r.recycle(rd);
    }
    assert_eq!(r.role(), Role::Leader);
    r
}

#[test]
fn an_undersized_hint_cannot_overshoot_the_uncommitted_bound() {
    let mut cfg = common::default_cfg(1);
    cfg.max_uncommitted_bytes = 1024;
    let mut r = single_leader(cfg);
    let before = r.last_index();
    let big = Bytes::from(vec![0u8; 4096]);
    assert_eq!(
        r.propose_with(8, |_, _| big),
        Err(ProposeError::Backpressure)
    );
    assert_eq!(r.last_index(), before);
    assert!(r.uncommitted_bytes() <= 1024);
}

#[test]
fn more_voters_than_a_quorum_array_holds_are_refused() {
    let mut r = single_leader(common::default_cfg(1));
    let voters: BTreeSet<u64> = (1..=pscale_raft::MAX_VOTERS as u64 + 1).collect();
    assert_eq!(
        r.change_membership(voters, BTreeSet::new()),
        Err(ProposeError::Invalid)
    );
}

#[test]
fn a_recycled_ready_comes_back_empty() {
    let mut r = single_leader(common::default_cfg(1));
    let (t, i) = r.propose(Bytes::from_static(b"a")).unwrap();
    let rd = r.ready();
    assert_eq!(rd.entries.len(), 1);
    r.recycle(rd);
    r.persisted(t, i);
    let rd = r.ready();
    assert!(rd.entries.is_empty());
    assert_eq!(rd.committed.len(), 1);
    assert_eq!(rd.commit, Some(i), "only the commit index moved");
    assert!(rd.hard_state.is_none());
    r.recycle(rd);
    assert!(!r.has_ready());
}

#[test]
fn a_voter_bound_to_one_recoverer_tells_another_it_will_not_adopt() {
    // Without check-quorum, so that a follower of a live leader takes the promise.
    let mut c = Cluster::with_cfg(3, 6, Faults::none(), common::no_check_quorum);
    let l = c.elect();
    c.raft_mut(l).propose(Bytes::from_static(b"a")).unwrap();
    c.quiesce();
    let s = (1..=3).find(|&n| n != l).unwrap();
    c.raft_mut(s).step(msg(100, s, Body::Promise { epoch: 1 }));
    c.quiesce();
    let last = c.raft(s).last_index();
    let lt = c.raft(s).term_at(last).unwrap();
    let adopt_from = |recoverer| Body::AdoptFrom {
        epoch: 1,
        last_term: lt,
        last_index: last,
        targets: vec![(s, last)],
        recoverer,
    };
    // Bound to 100 by adopting its chosen log.
    c.raft_mut(s).step(msg(100, s, adopt_from(100)));
    let rd = c.raft_mut(s).ready();
    assert!(
        rd.persisted_messages
            .iter()
            .any(|m| m.to == 100 && matches!(m.body, Body::Adopted { .. }))
    );
    // 101 races for the same epoch: told, not left waiting.
    c.raft_mut(s).step(msg(101, s, adopt_from(101)));
    let rd = c.raft_mut(s).ready();
    assert!(
        rd.messages
            .iter()
            .any(|m| m.to == 101 && matches!(m.body, Body::AdoptFailed { epoch: 1 }))
    );
    // An older epoch is ignored silently.
    c.raft_mut(s).step(msg(
        102,
        s,
        Body::AdoptFrom {
            epoch: 0,
            last_term: lt,
            last_index: last,
            targets: vec![(s, last)],
            recoverer: 102,
        },
    ));
    assert!(c.raft_mut(s).ready().messages.is_empty());
}

#[test]
fn a_group_of_more_voters_than_a_quorum_array_holds_is_refused() {
    let m = Membership::new(1..=pscale_raft::MAX_VOTERS as u64 + 1);
    assert!(Raft::new(common::default_cfg(1), m, 0, Entropy::new(1)).is_err());
}

#[test]
fn a_large_recycled_ready_is_not_kept() {
    let mut r = single_leader(common::default_cfg(1));
    r.propose(Bytes::from_static(b"a")).unwrap();
    let mut big = Ready::default();
    big.entries.reserve(10_000);
    r.recycle(big);
    let rd = r.ready();
    assert_eq!(rd.entries.len(), 1);
    assert!(rd.entries.capacity() < 10_000);
}

#[test]
fn the_uncommitted_count_rises_by_each_entry_and_falls_once_it_commits() {
    let mut r = single_leader(common::default_cfg(1));
    let before = r.uncommitted_bytes();
    let (t, i) = r.propose(Bytes::from_static(b"abc")).unwrap();
    assert_eq!(r.uncommitted_bytes(), before + 3 + 32);
    let rd = r.ready();
    r.recycle(rd);
    r.persisted(t, i);
    let rd = r.ready();
    r.recycle(rd);
    assert_eq!(r.commit(), i);
    assert_eq!(r.uncommitted_bytes(), 0);
}

/// Sets one field of a ready.
type Fill = fn(&mut Ready, &Entry, &Message);

#[test]
fn every_ready_field_alone_makes_it_non_empty_and_only_log_state_must_persist() {
    let entry = Entry {
        term: 1,
        index: 1,
        kind: EntryKind::Normal,
        data: Bytes::new(),
    };
    let m = msg(1, 2, Body::TimeoutNow);
    let fill: [(Fill, bool); 11] = [
        (|r, _, _| r.hard_state = Some(HardState::default()), true),
        (|r, _, _| r.commit = Some(1), true),
        (|r, _, _| r.truncate_after = Some(1), true),
        (|r, e, _| r.entries.push(e.clone()), true),
        (|r, _, m| r.messages.push(m.clone()), false),
        (|r, _, m| r.persisted_messages.push(m.clone()), false),
        (|r, e, _| r.committed.push(e.clone()), false),
        (|r, _, _| r.cas = Some(ConfigRecord::default()), false),
        (|r, _, _| r.reads.push(ReadState { id: 1, index: 1 }), false),
        (|r, _, _| r.failed_reads.push(1), false),
        (|r, _, _| r.behind.push(2), false),
    ];
    for (i, (set, persist)) in fill.iter().enumerate() {
        let mut rd = Ready::default();
        set(&mut rd, &entry, &m);
        assert!(!rd.is_empty(), "field {i}");
        assert_eq!(rd.must_persist(), *persist, "field {i}");
    }
}

#[test]
fn a_restored_group_may_hold_exactly_max_voters_on_each_side_of_a_joint_change() {
    let max = pscale_raft::MAX_VOTERS as u64;
    let restore = |voters: std::ops::RangeInclusive<u64>, outgoing: Vec<u64>| {
        let hs = HardState {
            membership: Membership {
                voters: voters.collect(),
                outgoing: outgoing.into_iter().collect(),
                learners: BTreeSet::new(),
            },
            ..HardState::default()
        };
        Raft::restore(
            common::default_cfg(1),
            hs,
            0,
            0,
            Vec::new(),
            Entropy::new(1),
        )
    };
    assert!(restore(1..=max, vec![]).is_ok());
    assert!(restore(1..=max, (2..=max + 1).collect()).is_ok());
    assert!(restore(1..=max, (2..=max + 2).collect()).is_err());
    assert!(restore(1..=max + 1, vec![]).is_err());
}

#[test]
fn a_duplicated_promise_does_not_release_an_adopted_survivor() {
    let mut c = Cluster::with_cfg(3, 7, Faults::none(), common::no_check_quorum);
    let l = c.elect();
    c.raft_mut(l).propose(Bytes::from_static(b"a")).unwrap();
    c.quiesce();
    let s = (1..=3).find(|&n| n != l).unwrap();
    c.raft_mut(s).step(msg(100, s, Body::Promise { epoch: 1 }));
    c.quiesce();
    let last = c.raft(s).last_index();
    let lt = c.raft(s).term_at(last).unwrap();
    c.raft_mut(s).step(msg(
        100,
        s,
        Body::AdoptFrom {
            epoch: 1,
            last_term: lt,
            last_index: last,
            targets: vec![(s, last)],
            recoverer: 100,
        },
    ));
    let rd = c.raft_mut(s).ready();
    c.raft_mut(s).recycle(rd);
    // The network delivers 100's promise again, then 101 races for the same epoch.
    c.raft_mut(s).step(msg(100, s, Body::Promise { epoch: 1 }));
    let rd = c.raft_mut(s).ready();
    c.raft_mut(s).recycle(rd);
    c.raft_mut(s).step(msg(101, s, Body::Promise { epoch: 1 }));
    let rd = c.raft_mut(s).ready();
    assert!(
        !rd.persisted_messages
            .iter()
            .chain(&rd.messages)
            .any(|m| m.to == 101),
        "still bound to 100: 101 gets no report"
    );
}

#[test]
fn persisted_ignores_stale_unhanded_and_wrong_term_reports() {
    let mut r = single_leader(common::default_cfg(1));
    let (t, i) = r.propose(Bytes::from_static(b"a")).unwrap();
    let (t2, i2) = r.propose(Bytes::from_static(b"b")).unwrap();
    // Not handed out yet: a report of it is ignored.
    r.persisted(t2, i2);
    assert_eq!(r.stable_index(), i - 1);
    let rd = r.ready();
    r.recycle(rd);
    // The wrong term for the index: ignored.
    r.persisted(t + 7, i);
    assert_eq!(r.stable_index(), i - 1);
    r.persisted(t2, i2);
    assert_eq!(r.stable_index(), i2);
    // An older report after a newer one never lowers it.
    r.persisted(t, i);
    assert_eq!(r.stable_index(), i2);
}

#[test]
fn a_recycled_buffer_at_exactly_the_cap_is_kept() {
    let mut r = single_leader(common::default_cfg(1));
    r.propose(Bytes::from_static(b"a")).unwrap();
    let rd = Ready {
        entries: Vec::with_capacity(256),
        ..Ready::default()
    };
    let cap = rd.entries.capacity();
    r.recycle(rd);
    let rd = r.ready();
    assert_eq!(rd.entries.len(), 1);
    assert_eq!(rd.entries.capacity(), cap, "kept at the cap of 256");
}

fn entry(index: u64) -> Entry {
    Entry {
        term: 1,
        index,
        kind: EntryKind::Normal,
        data: Bytes::from_static(b"x"),
    }
}

#[test]
fn a_restored_node_with_committed_entries_has_a_ready_for_them_alone() {
    let hs = HardState {
        term: 1,
        commit: 3,
        membership: Membership::new([1, 2, 3]),
        ..HardState::default()
    };
    let entries = (1..=3).map(entry).collect();
    let mut r = Raft::restore(common::default_cfg(1), hs, 0, 0, entries, Entropy::new(1)).unwrap();
    assert!(r.has_ready(), "the committed entries are applied again");
    let rd = r.ready();
    assert_eq!(rd.committed.len(), 3);
    assert!(rd.hard_state.is_none() && rd.commit.is_none() && rd.messages.is_empty());
    r.recycle(rd);
    assert!(!r.has_ready());
}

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
