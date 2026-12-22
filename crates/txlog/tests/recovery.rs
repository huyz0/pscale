//! What a node does with a group's config record: it starts a recovery, and guards a change.

mod common;

use std::collections::BTreeSet;

use common::solo::{G, Rec, exchange, node, pair, settle};
use pscale_txlog::{ConfigRequest, Settings};

#[test]
fn a_node_without_a_leader_starts_a_recovery() {
    let mut n = node(1, &[1, 2, 3]);
    let mut h = Rec::default();
    for _ in 0..Settings::default().recover_after_ticks + 10 {
        n.tick(&mut h);
        settle(&mut n, &mut h);
    }
    assert_eq!(h.config, [ConfigRequest::Read { group: G }]);
    let record = pscale_raft::ConfigRecord {
        voters: BTreeSet::from([1, 2, 3]),
        ..Default::default()
    };
    n.config_read(&mut h, G, record, pscale_blob::Version::new("1"));
    assert!(n.recoverer(G).is_some(), "the record read starts it");
    assert!(n.recoverer(99).is_none());
}

/// A question asked twice may be answered twice, the second time with a rival's record. The recovery
/// under way began with the first: its CAS must fail.
#[test]
fn a_recovery_replaces_the_record_it_began_with_and_no_other() {
    let all: Vec<u64> = (1..=6).collect();
    let mut nodes: Vec<_> = [4, 5, 6]
        .map(|id| (id, node(id, &all), Rec::default()))
        .into();
    let record = pscale_raft::ConfigRecord {
        voters: all.iter().copied().collect(),
        ..Default::default()
    };
    let version = pscale_blob::Version::new;
    // Nobody hears a leader, so each will promise.
    for (_, n, h) in &mut nodes {
        for _ in 0..Settings::default().raft.election_ticks * 2 {
            n.tick(h);
            settle(n, h);
        }
    }
    let (_, n, h) = &mut nodes[0];
    n.config_read(h, G, record.clone(), version("1"));
    n.config_read(h, G, record, version("2"));
    let settings = Settings::default();
    for _ in 0..settings.gather_ticks + 2 * settings.retry_ticks {
        for i in 0..3 {
            let (_, n, h) = &mut nodes[i];
            n.tick(h);
            settle(n, h);
            for (to, batch) in std::mem::take(&mut h.sent) {
                if let Some((_, n, h)) = nodes.iter_mut().find(|(id, ..)| *id == to) {
                    n.receive(h, batch);
                    settle(n, h);
                }
            }
        }
    }
    // The claim is against the record it began with.
    let mut cas = nodes[0].2.config.iter().filter_map(|r| match r {
        ConfigRequest::Cas {
            expected, record, ..
        } => Some((expected.clone(), record.claimed, record.epoch)),
        ConfigRequest::Read { .. } => None,
    });
    assert_eq!(cas.next(), Some((Some(version("1")), 1, 0)));
    assert_eq!(cas.next(), None, "it waits for the answer");
}

/// A leader's change replaces the record: a claim that came to nothing must stay in it, or the next
/// recovery would take an epoch that voters have promised already.
#[test]
fn a_leaders_change_keeps_the_claim_in_the_record() {
    let (mut a, mut ha, _, _) = pair();
    a.change_membership(&mut ha, G, BTreeSet::from([1]), BTreeSet::new())
        .unwrap();
    let record = pscale_raft::ConfigRecord {
        claimed: 7,
        ..Default::default()
    };
    a.config_read(&mut ha, G, record, pscale_blob::Version::new("1"));
    let Some(ConfigRequest::Cas { record, .. }) = ha.config.pop() else {
        panic!("the leader writes the record first");
    };
    assert_eq!(record.claimed, 7);
}

#[test]
fn an_own_window_after_a_config_entry_applies_and_is_not_dropped() {
    let (mut a, mut ha, mut b, mut hb) = pair();
    a.change_membership(&mut ha, G, BTreeSet::from([1]), BTreeSet::new())
        .unwrap();
    a.config_read(
        &mut ha,
        G,
        Default::default(),
        pscale_blob::Version::new("1"),
    );
    let Some(ConfigRequest::Cas { origin, .. }) = ha.config.pop() else {
        panic!("the leader writes the record first");
    };
    a.cas_done(&mut ha, G, origin, Some(pscale_blob::Version::new("2")));
    // The joint entry is in the log, not committed; the window goes after it.
    let joint = a.raft(G).unwrap().last_index();
    a.submit(&mut ha, G, 10, b"w").unwrap();
    a.close_windows(&mut ha);
    assert_eq!(ha.proposed[0].2, joint + 1);
    for _ in 0..5 {
        exchange(&mut a, &mut ha, &mut b, &mut hb);
        a.tick(&mut ha);
    }
    assert!(ha.dropped.is_empty(), "{:?}", ha.dropped);
    assert_eq!(ha.applied.len(), 1);
}
