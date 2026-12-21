//! Edge paths: accessors, a single voter, and reads before the leader's term commits.

mod common;

use bytes::Bytes;
use common::{Cluster, Faults};
use pscale_raft::{Body, ConfigRecord, Membership, Message, Raft, Ready, Role};
use pscale_sim::Entropy;

#[test]
fn ready_helpers_and_accessors() {
    let r = Ready::default();
    assert!(r.is_empty());
    assert!(!r.must_persist());
    assert_eq!(r.last_entry(), None);
    let mut c = Cluster::new(3, 1, Faults::none());
    let l = c.elect();
    let raft = c.raft(l);
    assert_eq!(raft.id(), l);
    assert_eq!(raft.leader(), Some(l));
    assert_eq!(raft.epoch(), 0);
    assert_eq!(raft.stable_index(), raft.last_index());
    assert_eq!(raft.matched(l), Some(raft.stable_index()));
    assert!(raft.now() > 0);
    let rec = ConfigRecord {
        voters: [1, 2].into(),
        outgoing: [3].into(),
        ..ConfigRecord::default()
    };
    assert!(rec.membership().is_joint());
    assert!(Body::Installed { epoch: 1 }.is_for_recoverer());
    assert!(!Body::TimeoutNow.is_for_recoverer());
    let empty = Membership::default();
    assert_eq!(empty.quorum_index(|_| 3), u64::MAX);
    assert!(
        Raft::new(
            {
                let mut cfg = common::default_cfg(1);
                cfg.lease_ticks = cfg.election_ticks;
                cfg
            },
            Membership::new([1]),
            0,
            Entropy::new(1)
        )
        .is_err()
    );
}

#[test]
fn a_single_voter_commits_alone_and_serves_reads() {
    let mut r = Raft::new(
        common::default_cfg(1),
        Membership::new([1]),
        0,
        Entropy::new(3),
    )
    .unwrap();
    for _ in 0..60 {
        r.tick();
        let rd = r.ready();
        if let Some((t, i)) = rd.last_entry() {
            r.persisted(t, i);
        }
    }
    assert_eq!(r.role(), Role::Leader);
    let (t, i) = r.propose(Bytes::from_static(b"a")).unwrap();
    let rd = r.ready();
    assert!(rd.must_persist());
    r.persisted(t, i);
    assert_eq!(r.commit(), i);
    r.read_index(1).unwrap();
    let rd = r.ready();
    assert_eq!(rd.reads.len(), 1);
}

#[test]
fn reads_before_the_term_commits_wait_for_it() {
    let mut c = Cluster::new(3, 2, Faults::none());
    let l = c.elect();
    // Cut the leader off and let another win; then read on the new leader before its noop
    // commits.
    for x in 1..=3 {
        if x != l {
            c.cut.insert((l, x));
            c.cut.insert((x, l));
        }
    }
    let other = (1..=3).find(|&n| n != l).unwrap();
    let term = c.raft(other).term();
    c.raft_mut(other).step(Message {
        from: other,
        to: other,
        term,
        epoch: 0,
        body: Body::TimeoutNow,
    });
    // Deliver the votes but keep the noop's acknowledgements back: no write becomes durable.
    for _ in 0..20 {
        c.flush_ready();
        c.durable(other);
        let third = (1..=3).find(|&n| n != l && n != other).unwrap();
        c.durable(third);
        while !c.net.is_empty() {
            let m = c.net[0].clone();
            c.deliver(0);
            if c.raft(other).role() == Role::Leader && matches!(m.body, Body::VoteResp { .. }) {
                break;
            }
        }
        if c.raft(other).role() == Role::Leader {
            break;
        }
    }
    assert_eq!(c.raft(other).role(), Role::Leader);
    assert!(c.raft(other).commit() < c.raft(other).last_index());
    c.raft_mut(other).read_index(5).unwrap();
    c.flush_ready();
    assert!(!c.reads.contains(&(other, 5)));
    c.quiesce();
    // Served once the term's entry commits.
    assert!(c.reads.contains(&(other, 5)));
    c.tick_all(3);
    c.raft_mut(other).read_index(6).unwrap();
    c.quiesce();
    assert!(c.reads.contains(&(other, 6)));
}
