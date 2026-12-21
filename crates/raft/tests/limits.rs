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
    // Committed one at a time, each entry leaves the count once.
    let at: Vec<_> = [&b"a"[..], b"bb", b"cccc"]
        .iter()
        .map(|d| r.propose(Bytes::copy_from_slice(d)).unwrap())
        .collect();
    let rd = r.ready();
    r.recycle(rd);
    for (k, left) in [(0, 2 + 4 + 64), (1, 4 + 32), (2, 0)] {
        r.persisted(at[k].0, at[k].1);
        let rd = r.ready();
        r.recycle(rd);
        assert_eq!(r.commit(), at[k].1);
        assert_eq!(r.uncommitted_bytes(), left, "after committing entry {k}");
    }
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
