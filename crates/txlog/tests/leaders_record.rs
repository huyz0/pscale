//! What a leader writes over a group's config record, and what it must not.

mod common;

use std::collections::BTreeSet;

use common::oracle::ConfigStore;
use common::shelf::{serve, store_of};
use common::solo::{G, N, Rec, exchange, pair, settle};
use pscale_raft::{Body, Message};
use pscale_txlog::{ConfigRequest, Envelope, Settings};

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

/// The version such a leader learnt must not serve it later in its term either: its change is in the
/// log, commits after all, and is to be ended.
#[test]
fn a_leader_that_found_its_epoch_over_does_not_write_later() {
    let (mut a, mut ha, mut b, mut hb) = pair();
    let mut store = store_of([1, 2]);
    let alone = BTreeSet::from([a.id()]);
    a.change_membership(&mut ha, G, alone.clone(), BTreeSet::new())
        .unwrap();
    serve(&mut store, &mut a, &mut ha);
    serve(&mut store, &mut a, &mut ha);
    // Asked again before the first has committed; meanwhile a recovery writes the record.
    a.change_membership(&mut ha, G, alone, BTreeSet::new())
        .unwrap();
    store.record.epoch = 1;
    store.version += 1;
    serve(&mut store, &mut a, &mut ha);
    let puts = store.puts;
    for _ in 0..60 {
        exchange(&mut a, &mut ha, &mut b, &mut hb);
        serve(&mut store, &mut a, &mut ha);
        a.tick(&mut ha);
        b.tick(&mut hb);
    }
    assert!(!a.raft(G).unwrap().membership().outgoing.is_empty());
    assert_eq!((store.record.epoch, store.puts), (1, puts));
}

/// A leader that knows the record's version reads it again all the same before the write that ends a
/// dead recovery: the claim of that recovery changed it.
#[test]
fn a_leader_that_knows_the_version_takes_a_bound_voter_back() {
    let (mut a, mut ha, mut b, mut hb) = pair();
    let mut store = store_of([1, 2]);
    let (alone, both) = (BTreeSet::from([a.id()]), BTreeSet::from([1, 2]));
    let other = BTreeSet::from([b.id()]);
    // Two changes, after which all is as before and the version known.
    for (voters, learners) in [(alone, other), (both.clone(), BTreeSet::new())] {
        a.change_membership(&mut ha, G, voters, learners).unwrap();
        for _ in 0..100 {
            serve(&mut store, &mut a, &mut ha);
            exchange(&mut a, &mut ha, &mut b, &mut hb);
            a.tick(&mut ha);
            b.tick(&mut hb);
        }
    }
    assert_eq!(store.record.voters, both);
    // A voter that hears of no leader for a while promises a recovery, which claims the record and dies.
    let ticks = Settings::default().raft.election_ticks;
    for _ in 0..3 * ticks {
        b.tick(&mut hb);
        settle(&mut b, &mut hb);
        hb.sent.clear();
    }
    store.record.claimed = 1;
    store.version += 1;
    let msg = Message {
        from: 100,
        to: b.id(),
        term: 0,
        epoch: 0,
        body: Body::Promise { epoch: 1 },
    };
    b.receive(&mut hb, vec![Envelope { group: G, msg }]);
    settle(&mut b, &mut hb);
    hb.sent.clear();
    assert_eq!(b.raft(G).unwrap().promised(), 1);
    let (gets, puts, term) = (store.gets, store.puts, a.raft(G).unwrap().term());
    for _ in 0..ticks {
        exchange(&mut a, &mut ha, &mut b, &mut hb);
        serve(&mut store, &mut a, &mut ha);
        a.tick(&mut ha);
        b.tick(&mut hb);
    }
    assert_eq!((store.gets, store.puts), (gets + 1, puts + 1));
    a.submit(&mut ha, G, 10, b"x").unwrap();
    a.close_windows(&mut ha);
    exchange(&mut a, &mut ha, &mut b, &mut hb);
    let (l, f) = (a.raft(G).unwrap(), b.raft(G).unwrap());
    assert_eq!((l.term(), l.commit()), (term, l.last_index()));
    assert_eq!(f.last_index(), l.last_index());
}
