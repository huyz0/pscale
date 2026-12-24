//! The leader's clock and the election paths in detail: heartbeat cadence, when a stalled
//! transfer is dropped, one vote request per voter while joint, a vote kept within its term,
//! pending reads failed on stepping down, and what a new leader inherits.

mod common;

use bytes::Bytes;
use common::{Cluster, Faults, set};
use pscale_raft::{Body, EntryKind, Membership, Message, ProposeError, Raft, Role};
use pscale_sim::Entropy;

fn heartbeats(msgs: &[Message]) -> usize {
    msgs.iter()
        .filter(|m| matches!(&m.body, Body::Append { entries, .. } if entries.is_empty()))
        .count()
}

#[test]
fn a_leader_heartbeats_every_heartbeat_ticks_and_no_more() {
    let mut c = Cluster::new(3, 30, Faults::none());
    let l = c.elect();
    c.quiesce();
    // Tells the followers that the term's first entry is committed: no heartbeat, but as empty.
    c.raft_mut(l).tick();
    c.quiesce();
    let hb = common::default_cfg(l).heartbeat_ticks;
    // Align: tick until a heartbeat goes out.
    loop {
        c.raft_mut(l).tick();
        let rd = c.raft_mut(l).ready();
        let n = heartbeats(&rd.messages);
        c.raft_mut(l).recycle(rd);
        if n > 0 {
            break;
        }
    }
    for round in 0..3 {
        for t in 1..=hb {
            c.raft_mut(l).tick();
            let rd = c.raft_mut(l).ready();
            let n = heartbeats(&rd.messages);
            c.raft_mut(l).recycle(rd);
            let want = if t == hb { 2 } else { 0 };
            assert_eq!(n, want, "round {round}, tick {t} of {hb}");
        }
    }
}

#[test]
fn a_stalled_transfer_runs_a_full_election_timeout_before_it_is_dropped() {
    let mut c = Cluster::new(3, 31, Faults::none());
    let l = c.elect();
    let t = (1..=3).find(|&n| n != l).unwrap();
    c.cut.insert((l, t));
    c.cut.insert((t, l));
    c.raft_mut(l).propose(Bytes::from_static(b"a")).unwrap();
    c.quiesce();
    // Start the transfer between two of the leader's check-quorum rounds.
    for _ in 0..7 {
        c.raft_mut(l).tick();
        c.quiesce();
    }
    c.raft_mut(l).transfer_leader(t).unwrap();
    let e = common::default_cfg(l).election_ticks;
    for i in 1..e {
        c.raft_mut(l).tick();
        c.quiesce();
        assert!(c.raft(l).transferring(), "dropped after {i} of {e} ticks");
    }
    for _ in 0..e {
        c.raft_mut(l).tick();
        c.quiesce();
    }
    assert!(!c.raft(l).transferring());
}

#[test]
fn a_joint_candidate_asks_each_voter_once() {
    let mut m = Membership::new([1, 2, 3]);
    m.outgoing = set(&[2, 3, 4]);
    let mut r = Raft::new(common::default_cfg(1), m, 0, Entropy::new(9)).unwrap();
    for _ in 0..100 {
        r.tick();
        let rd = r.ready();
        let to: Vec<u64> = rd
            .messages
            .iter()
            .chain(&rd.persisted_messages)
            .filter(|m| matches!(m.body, Body::PreVote { .. }))
            .map(|m| m.to)
            .collect();
        r.recycle(rd);
        if !to.is_empty() {
            let mut sorted = to.clone();
            sorted.sort_unstable();
            assert_eq!(sorted, vec![2, 3, 4], "asked {to:?}");
            return;
        }
    }
    panic!("never campaigned");
}

#[test]
fn hearing_the_leader_of_the_term_it_voted_in_keeps_the_vote() {
    // Without pre-vote and check-quorum, so votes go straight through.
    let mut cfg = common::default_cfg(3);
    cfg.pre_vote = false;
    cfg.check_quorum = false;
    let mut r = Raft::new(cfg, Membership::new([1, 2, 3]), 0, Entropy::new(4)).unwrap();
    let vote = |from: u64| Message {
        from,
        to: 3,
        term: 5,
        epoch: 0,
        body: Body::Vote {
            last_term: 0,
            last_index: 0,
            transfer: false,
        },
    };
    r.step(vote(1));
    let granted = |r: &mut Raft, to: u64| {
        let rd = r.ready();
        let g = rd
            .messages
            .iter()
            .chain(&rd.persisted_messages)
            .any(|m| m.to == to && matches!(m.body, Body::VoteResp { granted: true }));
        r.recycle(rd);
        g
    };
    assert!(granted(&mut r, 1));
    // 1 won term 5 and heartbeats: same term, the vote stays.
    r.step(Message {
        from: 1,
        to: 3,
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
    let _ = granted(&mut r, 1);
    r.step(vote(2));
    assert!(!granted(&mut r, 2), "two votes in one term");
    assert_eq!(r.hard_state().vote, Some(1));
}

#[test]
fn stepping_down_fails_every_read_still_waiting() {
    let mut c = Cluster::new(3, 32, Faults::none());
    let l = c.elect();
    for o in (1..=3).filter(|&n| n != l) {
        c.cut.insert((l, o));
        c.cut.insert((o, l));
    }
    c.raft_mut(l).read_index(41).unwrap();
    c.quiesce();
    let e = common::default_cfg(l).election_ticks;
    let mut failed = Vec::new();
    for _ in 0..2 * e {
        c.raft_mut(l).tick();
        let rd = c.raft_mut(l).ready();
        failed.extend(rd.failed_reads.iter().copied());
        c.raft_mut(l).recycle(rd);
    }
    assert_ne!(c.raft(l).role(), Role::Leader);
    assert_eq!(failed, vec![41]);
    // A follower stepping down again fails nothing.
    let term = c.raft(l).term() + 1;
    c.raft_mut(l).step(Message {
        from: 9,
        to: l,
        term,
        epoch: 0,
        body: Body::Append {
            prev_index: 0,
            prev_term: 0,
            entries: Vec::new().into(),
            commit: 0,
            ctx: 0,
        },
    });
    assert!(c.raft_mut(l).ready().failed_reads.is_empty());
}

#[test]
fn a_new_leader_counts_inherited_entries_and_waits_for_an_inherited_change() {
    use pscale_raft::{Entry, HardState};
    let e = |index, kind| Entry {
        term: 1,
        index,
        kind,
        data: Bytes::from_static(b"0123456789"),
    };
    let entries = vec![
        e(1, EntryKind::Normal),
        e(2, EntryKind::Normal),
        e(3, EntryKind::Config(Membership::new([1]))),
    ];
    let hs = HardState {
        term: 1,
        commit: 1,
        membership: Membership::new([1]),
        ..HardState::default()
    };
    let mut r = Raft::restore(common::default_cfg(1), hs, 0, 0, entries, Entropy::new(2)).unwrap();
    for _ in 0..100 {
        r.tick();
        if r.role() == Role::Leader {
            break;
        }
        let rd = r.ready();
        r.recycle(rd);
    }
    assert_eq!(r.role(), Role::Leader);
    // Entries 2 and 3 (42 bytes each) and the new leader's no-op (32), nothing committed.
    assert_eq!(r.uncommitted_bytes(), 42 + 42 + 32);
    assert_eq!(
        r.change_membership(set(&[1]), set(&[2])),
        Err(ProposeError::ChangeInProgress),
        "the inherited change at 3 is still pending"
    );
}

#[test]
fn a_new_leader_with_only_data_uncommitted_may_change_membership() {
    use pscale_raft::{Entry, HardState};
    let entries: Vec<Entry> = (1..=3)
        .map(|index| Entry {
            term: 1,
            index,
            kind: EntryKind::Normal,
            data: Bytes::from_static(b"x"),
        })
        .collect();
    let hs = HardState {
        term: 1,
        commit: 1,
        membership: Membership::new([1]),
        ..HardState::default()
    };
    let mut r = Raft::restore(common::default_cfg(1), hs, 0, 0, entries, Entropy::new(2)).unwrap();
    while r.role() != Role::Leader {
        r.tick();
        let rd = r.ready();
        r.recycle(rd);
    }
    assert_eq!(r.change_membership(set(&[1]), set(&[2])), Ok(()));
}

#[test]
fn a_candidate_rejected_in_its_term_keeps_its_own_vote() {
    let mut cfg = common::default_cfg(1);
    cfg.pre_vote = false;
    cfg.check_quorum = false;
    let mut r = Raft::new(cfg, Membership::new([1, 2, 3]), 0, Entropy::new(6)).unwrap();
    let mut term = 0;
    for _ in 0..100 {
        r.tick();
        let rd = r.ready();
        let asked = rd
            .messages
            .iter()
            .chain(&rd.persisted_messages)
            .any(|m| matches!(m.body, Body::Vote { .. }));
        r.recycle(rd);
        if asked {
            term = r.term();
            break;
        }
    }
    assert!(term > 0, "campaigned");
    for from in [2, 3] {
        r.step(Message {
            from,
            to: 1,
            term,
            epoch: 0,
            body: Body::VoteResp { granted: false },
        });
    }
    assert_eq!(r.role(), Role::Follower);
    assert_eq!(r.term(), term);
    assert_eq!(
        r.hard_state().vote,
        Some(1),
        "it voted for itself in this term"
    );
}
