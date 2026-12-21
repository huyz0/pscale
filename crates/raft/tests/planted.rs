//! Scripted races for two recovery rules whose failures random runs reach rarely: the
//! promise's binding to one recoverer, and counting promises in the outgoing set while joint.
//! Each production run keeps the acknowledged entry; with the rule's switch off (feature
//! `mutants`) the same script loses it.

mod common;

use std::collections::BTreeSet;

use bytes::Bytes;
use common::{Cluster, Faults};
use pscale_raft::{Body, Index, NodeId, RecoveryPhase};

fn commit_some(c: &mut Cluster, n: usize) {
    let l = c.elect();
    for _ in 0..n {
        c.raft_mut(l).propose(Bytes::from_static(b"v")).unwrap();
    }
    c.quiesce();
}

/// A recoverer that lost the race delivers its adoption late, after the winner installed and
/// the new leader committed on every survivor. Returns the survivors' logs at the commit.
fn a_late_adoption(cfg: fn(NodeId) -> pscale_raft::Config) -> (Cluster, Index, Vec<NodeId>) {
    let mut c = Cluster::with_cfg(6, 33, Faults::none(), cfg);
    commit_some(&mut c, 3);
    let l = c.leader().unwrap();
    let lost: Vec<NodeId> = std::iter::once(l)
        .chain((1..=6).filter(|&n| n != l).take(2))
        .collect();
    for &n in &lost {
        c.crash(n);
    }
    let survivors: Vec<NodeId> = (1..=6).filter(|n| !lost.contains(n)).collect();
    // 101 gathers every survivor's report, then its adoption is held in the network.
    c.recover(101);
    let adoption = |m: &mut pscale_raft::Message| {
        matches!(
            m.body,
            Body::AdoptFrom { recoverer: 101, .. } | Body::Adopt { recoverer: 101, .. }
        )
    };
    let mut held = Vec::new();
    for _ in 0..50 {
        c.tick_recoverers();
        held.extend(c.net.extract_if(.., adoption));
        c.quiesce();
        if c.recoverers[&101].phase() == RecoveryPhase::Adopting {
            break;
        }
    }
    held.extend(c.net.extract_if(.., adoption));
    assert!(
        held.iter()
            .any(|m| matches!(m.body, Body::AdoptFrom { .. })),
        "101 reached its adoption"
    );
    c.recoverers.remove(&101);
    // 100 wins: it rebinds the survivors (none had adopted), adopts, CASes and installs.
    c.recover(100);
    for _ in 0..300 {
        c.tick_recoverers();
        c.quiesce();
    }
    assert_eq!(c.recoverers[&100].phase(), RecoveryPhase::Done);
    let leader = c.leader().expect("the installed leader");
    c.tick_all(20);
    c.raft_mut(leader)
        .propose(Bytes::from_static(b"y"))
        .unwrap();
    c.quiesce();
    let y = *c.acked.keys().next_back().unwrap();
    for &s in &survivors {
        assert!(c.raft(s).entry(y).is_some(), "y is on survivor {s}");
    }
    // The loser's adoption arrives now.
    c.net.extend(held);
    c.quiesce();
    (c, y, survivors)
}

#[test]
fn a_losing_recoverers_late_adoption_is_refused_once_installed() {
    let (c, y, survivors) = a_late_adoption(common::no_check_quorum);
    for &s in &survivors {
        assert!(c.raft(s).entry(y).is_some(), "y survives on {s}");
    }
    c.check();
}

#[cfg(feature = "mutants")]
#[test]
fn without_the_binding_a_late_adoption_erases_an_acknowledged_commit() {
    fn cfg(id: u64) -> pscale_raft::Config {
        let mut c = common::no_check_quorum(id);
        c.rules.promise_binding = false;
        c
    }
    let (c, y, survivors) = a_late_adoption(cfg);
    assert!(
        survivors.iter().any(|&s| c.raft(s).entry(y).is_none()),
        "the acknowledged entry is gone from a survivor"
    );
}

/// AZ+1 while a change from six voters to four (one of them new) is joint in the record but
/// its entry has not committed. Entry x is acknowledged on four old voters, one of which, `h`,
/// is in the new set and unreachable while recovery starts. Returns x's index, the cluster and
/// the new set.
fn az_plus_one_while_joint(
    cfg: fn(NodeId) -> pscale_raft::Config,
    start: fn(&mut Cluster),
) -> (Cluster, Index, BTreeSet<NodeId>) {
    let mut c = Cluster::with_voters(7, 6, 41, Faults::none(), cfg);
    let l = c.elect();
    let others: Vec<NodeId> = (1..=6).filter(|&n| n != l).collect();
    let (s1, s2, h) = (others[0], others[1], others[2]);
    // s1 and s2 miss x: it is acknowledged on the leader, h and the other two.
    for s in [s1, s2] {
        c.cut.insert((l, s));
    }
    c.raft_mut(l).propose(Bytes::from_static(b"x")).unwrap();
    c.quiesce();
    let x = *c.acked.keys().next_back().expect("x acknowledged");
    assert!(c.raft(s1).entry(x).is_none() && c.raft(s2).entry(x).is_none());
    c.cut.clear();
    // The change's record CAS lands; its entry never commits: the leader and the two other
    // old-only voters are lost with it.
    let incoming: BTreeSet<NodeId> = [h, s1, s2, 7].into();
    c.raft_mut(l)
        .change_membership(incoming.clone(), BTreeSet::new())
        .unwrap();
    c.flush_ready();
    assert!(!c.record.outgoing.is_empty(), "the record is joint");
    for &n in [l, others[3], others[4]].iter() {
        c.crash(n);
    }
    c.net.clear();
    // h is unreachable for a while.
    for n in [100, 101] {
        c.cut.insert((n, h));
        c.cut.insert((h, n));
    }
    start(&mut c);
    for _ in 0..20 {
        c.tick_recoverers();
        c.quiesce();
    }
    c.cut.clear();
    for _ in 0..300 {
        c.tick_recoverers();
        c.quiesce();
    }
    (c, x, incoming)
}

#[test]
fn az_plus_one_while_joint_waits_for_an_outgoing_quorum_of_promises() {
    let (c, x, _) = az_plus_one_while_joint(common::no_check_quorum, |c| c.recover(100));
    assert_eq!(c.recoverers[&100].phase(), RecoveryPhase::Done);
    for &v in &c.record.voters {
        assert!(c.raft(v).entry(x).is_some(), "x survives on new voter {v}");
    }
    c.check();
}

#[cfg(feature = "mutants")]
#[test]
#[should_panic(expected = "two commits at")]
fn counting_the_incoming_set_loses_an_acknowledged_commit() {
    fn cfg(id: u64) -> pscale_raft::Config {
        let mut c = common::no_check_quorum(id);
        c.rules.count_outgoing = false;
        c
    }
    fn start(c: &mut Cluster) {
        let rules = pscale_raft::Rules {
            count_outgoing: false,
            ..pscale_raft::Rules::default()
        };
        let r = pscale_raft::Recoverer::new_with_rules(100, c.record.clone(), 5, 10, rules);
        c.add_recoverer(100, r);
    }
    // The oracle sees the new leader commit another entry at x's index.
    az_plus_one_while_joint(cfg, start);
}
