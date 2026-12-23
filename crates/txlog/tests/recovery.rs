//! What a node does with a group's config record: it starts a recovery, and guards a change.

mod common;

use std::collections::BTreeSet;

use common::oracle::{Answer, ConfigStore};
use common::solo::{G, N, Rec, exchange, node, pair, settle};
use pscale_raft::{Body, Message, RecoveryPhase};
use pscale_txlog::{ConfigRequest, Envelope, Settings};

/// Answers what `n` has asked of `store`.
fn serve(store: &mut ConfigStore, n: &mut N, h: &mut Rec) {
    for req in std::mem::take(&mut h.config) {
        match (store.answer(&req), req) {
            (Answer::Read(record, version), _) => n.config_read(h, G, record, version),
            (Answer::Cas(version), ConfigRequest::Cas { origin, .. }) => {
                n.cas_done(h, G, origin, version);
            }
            _ => unreachable!(),
        }
    }
}

fn store_of(voters: impl IntoIterator<Item = u64>) -> ConfigStore {
    ConfigStore {
        record: pscale_raft::ConfigRecord {
            voters: voters.into_iter().collect(),
            ..Default::default()
        },
        version: 1,
        ..Default::default()
    }
}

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
        for _ in 0..Settings::default().recover_after_ticks + 10 {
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

/// Leaves a group of two in the joint configuration of a change to its leader alone: written in the
/// record and in the log, with the write that ends it still to come.
fn joint() -> (N, Rec, N, Rec, ConfigStore) {
    let (mut a, mut ha, mut b, mut hb) = pair();
    let mut store = store_of([1, 2]);
    let alone = BTreeSet::from([a.id()]);
    a.change_membership(&mut ha, G, alone, BTreeSet::new())
        .unwrap();
    serve(&mut store, &mut a, &mut ha);
    serve(&mut store, &mut a, &mut ha);
    assert!(!store.record.outgoing.is_empty());
    for _ in 0..20 {
        exchange(&mut a, &mut ha, &mut b, &mut hb);
        a.tick(&mut ha);
        b.tick(&mut hb);
    }
    assert!(!b.raft(G).unwrap().membership().outgoing.is_empty());
    assert_eq!(ha.config.len(), 1, "the write that ends it");
    (a, ha, b, hb, store)
}

/// Runs both for a while; the record and the group must end in the new configuration, at a bounded
/// number of requests.
fn ends(mut a: N, mut ha: Rec, mut b: N, mut hb: Rec, mut store: ConfigStore) {
    let voters = store.record.voters.clone();
    for _ in 0..3_000 {
        serve(&mut store, &mut a, &mut ha);
        serve(&mut store, &mut b, &mut hb);
        exchange(&mut a, &mut ha, &mut b, &mut hb);
        a.tick(&mut ha);
        b.tick(&mut hb);
    }
    assert!(store.record.outgoing.is_empty(), "{:?}", store.record);
    let stays = if voters.contains(&a.id()) { &a } else { &b };
    let m = stays.raft(G).unwrap().membership();
    assert_eq!((&m.voters, m.outgoing.len()), (&voters, 0));
    assert!(
        store.gets <= 4 && store.puts <= 5,
        "{} GETs, {} PUTs",
        store.gets,
        store.puts
    );
}

/// A claim changes the record's version: the leader's next write of it is refused, and the leader
/// after reads it again.
#[test]
fn a_claim_that_comes_to_nothing_does_not_leave_a_group_joint() {
    let (a, ha, b, hb, mut store) = joint();
    store.record.claimed = 1;
    store.version += 1;
    ends(a, ha, b, hb, store);
}

/// So does the leader lost before it wrote the record, whose version no other node knows.
#[test]
fn a_leader_lost_while_joint_does_not_leave_the_group_joint() {
    let (mut a, mut ha, mut b, mut hb, store) = joint();
    ha.config.clear();
    let settings = Settings::default().raft;
    // Without an answer it steps down; then the other campaigns first.
    for _ in 0..settings.election_ticks * 3 {
        a.tick(&mut ha);
        settle(&mut a, &mut ha);
        ha.sent.clear();
    }
    for _ in 0..settings.election_ticks * 6 {
        b.tick(&mut hb);
        exchange(&mut a, &mut ha, &mut b, &mut hb);
    }
    assert_eq!(b.raft(G).unwrap().role(), pscale_raft::Role::Leader);
    assert!(matches!(hb.config[..], [ConfigRequest::Read { .. }]));
    // The answer is lost once: it asks again.
    hb.config.clear();
    ends(a, ha, b, hb, store);
}

/// A leader that a recovery left out must not write over the configuration that recovery installed,
/// though it reads the record's version now.
#[test]
fn a_leader_of_an_epoch_that_is_over_writes_nothing() {
    let (mut a, mut ha, mut b, mut hb) = pair();
    let mut store = store_of([1, 2]);
    a.change_membership(&mut ha, G, BTreeSet::from([a.id()]), BTreeSet::new())
        .unwrap();
    store.record.epoch = 1;
    serve(&mut store, &mut a, &mut ha);
    assert!(ha.config.is_empty());
    assert_eq!(ha.refused.len(), 1);
    exchange(&mut a, &mut ha, &mut b, &mut hb);
    assert_eq!(store.puts, 0);
}

/// Nor one that would end a change, when the record is of a later epoch or a later leader.
#[test]
fn a_leader_that_ends_a_change_writes_over_no_later_record() {
    for (epoch, term) in [(1, 0), (0, 1_000)] {
        let (mut a, mut ha, mut b, mut hb, mut store) = joint();
        ha.config.clear();
        for _ in 0..Settings::default().raft.election_ticks * 3 {
            a.tick(&mut ha);
            settle(&mut a, &mut ha);
            ha.sent.clear();
        }
        while hb.config.is_empty() {
            b.tick(&mut hb);
            exchange(&mut a, &mut ha, &mut b, &mut hb);
        }
        store.record.epoch = epoch;
        store.record.term = term;
        let puts = store.puts;
        serve(&mut store, &mut b, &mut hb);
        assert!(hb.config.is_empty(), "epoch {epoch} term {term}");
        assert_eq!(store.puts, puts);
        assert_ne!(b.raft(G).unwrap().role(), pscale_raft::Role::Leader);
    }
}

/// A node may come to lead while its recovery is under way. What it then writes as the leader is
/// a rival's write to the recovery, whose last one must fail: else the voters it had removed would be a
/// group of their own beside it.
#[test]
fn a_leader_ends_the_recovery_of_its_own_node() {
    let mut store = store_of(1..=5);
    let all: Vec<u64> = (1..=5).collect();
    let mut nodes: Vec<_> = all
        .iter()
        .map(|&id| (node(id, &all), Rec::default()))
        .collect();
    let turn = |nodes: &mut Vec<(N, Rec)>, store: &mut ConfigStore, on: bool, alone: bool| {
        // Off: only node 1 has a clock, and its questions wait.
        for i in 0..5 {
            let (n, h) = &mut nodes[i];
            if on || i == 0 {
                n.tick(h);
            }
            settle(n, h);
            if on {
                serve(store, n, h);
            }
            for (to, batch) in std::mem::take(&mut h.sent) {
                let to = to as usize - 1;
                // Alone: 1 and 2 on one side, but the recovery of 1 reaches the others.
                let recovers = |e: &Envelope| {
                    e.msg.body.is_for_recoverer()
                        || matches!(
                            e.msg.body,
                            Body::Promise { .. } | Body::AdoptFrom { .. } | Body::Adopt { .. }
                        )
                };
                let mut batch = batch;
                if alone && (i < 2) != (to < 2) {
                    batch.retain(recovers);
                }
                let (n, h) = &mut nodes[to];
                n.receive(h, batch);
                settle(n, h);
            }
        }
    };
    // Nobody hears anybody until node 1 wants the record; then its claim is on the way.
    let mut ticks = 0;
    while nodes[0].1.config.is_empty() {
        ticks += 1;
        for (i, (n, h)) in nodes.iter_mut().enumerate() {
            if i == 0 || ticks < 300 {
                n.tick(h);
                settle(n, h);
            }
            h.sent.clear();
        }
    }
    let (n, h) = &mut nodes[0];
    serve(&mut store, n, h);
    let role = |n: &N| n.raft(G).unwrap().role();
    let mut t = 0;
    while role(&nodes[0].0) != pscale_raft::Role::Leader {
        turn(&mut nodes, &mut store, false, false);
        t += 1;
        assert!(t < 5_000, "node 1 never led");
    }
    let phase = nodes[0].0.recoverer(G).map(|r| r.phase());
    assert_eq!(phase, Some(RecoveryPhase::Claiming), "after {t} ticks");
    // The claim lands, and the leader removes three voters.
    for _ in 0..100 {
        turn(&mut nodes, &mut store, true, false);
    }
    assert_eq!(store.record.claimed, 1);
    let (n, h) = &mut nodes[0];
    n.change_membership(h, G, BTreeSet::from([1, 2]), BTreeSet::new())
        .unwrap();
    for _ in 0..40 {
        turn(&mut nodes, &mut store, true, false);
    }
    assert_eq!(store.record.voters, BTreeSet::from([1, 2]));
    for _ in 0..600 {
        turn(&mut nodes, &mut store, true, true);
    }
    assert_eq!(store.record.voters, BTreeSet::from([1, 2]));
    assert_eq!(role(&nodes[0].0), pscale_raft::Role::Leader);
    assert!(
        nodes[2..]
            .iter()
            .all(|(n, _)| role(n) != pscale_raft::Role::Leader)
    );
}

/// A leader that read the record and lost its quorum before the answer is without a leader at once, but
/// not for long enough to recover the group.
#[test]
fn a_late_answer_starts_no_recovery() {
    let (mut a, mut ha, _, _) = pair();
    let mut store = store_of([1, 2]);
    a.change_membership(&mut ha, G, BTreeSet::from([a.id()]), BTreeSet::new())
        .unwrap();
    while !a.raft(G).unwrap().without_leader() {
        a.tick(&mut ha);
        settle(&mut a, &mut ha);
    }
    serve(&mut store, &mut a, &mut ha);
    assert!(a.recoverer(G).is_none());
}

/// A recovery that has written its configuration resends the install until all have it. It must not
/// outlive a later one, nor keep this node from starting one.
#[test]
fn a_recovery_that_is_over_is_dropped() {
    let all: Vec<u64> = (1..=6).collect();
    let mut store = store_of(1..=6);
    let mut nodes: Vec<_> = [4, 5, 6]
        .map(|id| (id, node(id, &all), Rec::default()))
        .into();
    for (_, n, h) in &mut nodes {
        for _ in 0..Settings::default().recover_after_ticks + 10 {
            n.tick(h);
            settle(n, h);
        }
        h.sent.clear();
        h.config.clear();
    }
    let version = pscale_blob::Version::new("1");
    let (_, n, h) = &mut nodes[0];
    n.config_read(h, G, store.record.clone(), version);
    for _ in 0..100 {
        for i in 0..3 {
            let (_, n, h) = &mut nodes[i];
            n.tick(h);
            settle(n, h);
            serve(&mut store, n, h);
            for (to, mut batch) in std::mem::take(&mut h.sent) {
                // Node 6 never hears that it is over.
                batch.retain(|e| to != 6 || !matches!(e.msg.body, Body::Install { .. }));
                if let Some((_, n, h)) = nodes.iter_mut().find(|(id, ..)| *id == to) {
                    n.receive(h, batch);
                    settle(n, h);
                }
            }
        }
    }
    assert_eq!(store.record.epoch, 1);
    let (_, n, h) = &mut nodes[0];
    assert_eq!(n.recoverer(G).unwrap().phase(), RecoveryPhase::Installing);
    // Alone for long enough, it reads the record for another.
    h.config.clear();
    let settings = Settings::default();
    for _ in 0..settings.recover_after_ticks + 2 * settings.raft.election_ticks {
        n.tick(h);
        settle(n, h);
    }
    assert_eq!(h.config, [ConfigRequest::Read { group: G }]);
    // One that is not in the group it installed goes on with it, since nobody else would.
    let mut others = store.record.clone();
    others.voters.remove(&4);
    n.config_read(h, G, others, pscale_blob::Version::new("9"));
    assert_eq!(n.recoverer(G).unwrap().epoch(), 1);
    h.config.clear();
    for _ in 0..settings.recover_after_ticks {
        n.tick(h);
        settle(n, h);
    }
    assert_eq!(h.config, [ConfigRequest::Read { group: G }]);
    serve(&mut store, n, h);
    assert_eq!(n.recoverer(G).unwrap().epoch(), 2);
    // And a promise to a later one ends that.
    let msg = Message {
        from: 5,
        to: 4,
        term: 0,
        epoch: 1,
        body: Body::Promise { epoch: 3 },
    };
    n.receive(h, vec![Envelope { group: G, msg }]);
    n.tick(h);
    assert!(n.recoverer(G).is_none());
}

#[test]
fn a_node_that_hears_a_leader_again_stops_asking() {
    let (mut a, mut ha, mut b, mut hb) = pair();
    let mut store = store_of([1, 2]);
    while b.recoverer(G).is_none() {
        b.tick(&mut hb);
        settle(&mut b, &mut hb);
        serve(&mut store, &mut b, &mut hb);
    }
    assert_eq!(b.recoverer(G).unwrap().phase(), RecoveryPhase::Asking);
    hb.sent.clear();
    for _ in 0..Settings::default().raft.heartbeat_ticks * 2 {
        a.tick(&mut ha);
        exchange(&mut a, &mut ha, &mut b, &mut hb);
        b.tick(&mut hb);
    }
    assert!(b.recoverer(G).is_none());
}
