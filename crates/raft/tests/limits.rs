//! Bounds and buffers: an undersized size hint, the voter cap, recycled readies, and a bound
//! voter refusing a racing recoverer.

mod common;

use std::collections::BTreeSet;

use bytes::Bytes;
use common::{Cluster, Faults};
use pscale_raft::{Body, Membership, Message, ProposeError, Raft, Ready, Role};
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
    let mut c = Cluster::new(3, 6, Faults::none());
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
