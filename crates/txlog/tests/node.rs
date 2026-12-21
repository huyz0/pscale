//! `Node` on its own: the refusals and drops a runtime sees, purge, faults that stop a group,
//! and a follower that opens what its leader applied from plaintext.

mod common;

use std::collections::BTreeSet;

use common::solo::{G, Rec, exchange, leader, multi, node, pair, settle};
use pscale_raft::{ProposeError, Role};
use pscale_txlog::{ConfigRequest, Dropped, GroupId, SealError, Settings, SubmitError};

#[test]
fn a_leader_commits_applies_and_purges_its_windows() {
    let (mut n, mut h) = leader();
    assert_eq!(n.id(), 1);
    assert_eq!(n.groups().collect::<Vec<_>>(), [G]);
    assert_eq!(n.submit(&mut h, G, 20, b"b").unwrap(), (0, 0));
    assert_eq!(n.submit(&mut h, G, 10, b"a").unwrap(), (0, 1));
    n.close_windows(&mut h);
    settle(&mut n, &mut h);
    let i = h.proposed[0].2;
    // Database by database, each in window order: what a follower opening it sees.
    assert_eq!(
        h.applied,
        [(i, 1, 10, b"a".to_vec()), (i, 0, 20, b"b".to_vec())]
    );
    assert!(!n.store().in_flight(), "every flush finished");
    n.purge(&mut h, G, i);
    settle(&mut n, &mut h);
    assert_eq!(n.raft(G).unwrap().first_index(), i + 1);
    n.purge(&mut h, 99, i);
}

#[test]
fn a_full_window_closes_at_its_byte_bound() {
    let (mut n, mut h) = leader();
    let big = vec![1u8; Settings::default().window_bytes];
    n.submit(&mut h, G, 10, &big).unwrap();
    assert_eq!(h.proposed.len(), 1, "closed without the timer");
    settle(&mut n, &mut h);
    assert_eq!(h.applied.len(), 1);
}

#[test]
fn refusals_name_their_reason() {
    let (mut n, mut h) = leader();
    assert_eq!(n.submit(&mut h, 99, 10, b"x"), Err(SubmitError::NoGroup));
    assert_eq!(n.submit(&mut h, G, 30, b"x"), Err(SubmitError::NoKey(30)));
    let mut f = node(2, &[1, 2, 3]);
    assert_eq!(
        f.submit(&mut h, G, 10, b"x"),
        Err(SubmitError::NotLeader(None))
    );
    assert_eq!(
        f.change_membership(&mut h, G, BTreeSet::from([2]), BTreeSet::new()),
        Err(SubmitError::NotLeader(None))
    );
    assert_eq!(
        n.change_membership(&mut h, 99, BTreeSet::from([2]), BTreeSet::new()),
        Err(SubmitError::NoGroup)
    );
    // A change Raft refuses once the record is read: voters and learners overlap.
    n.change_membership(&mut h, G, BTreeSet::from([1]), BTreeSet::from([1]))
        .unwrap();
    assert_eq!(h.config, [ConfigRequest::Read { group: G }]);
    n.config_read(
        &mut h,
        G,
        Default::default(),
        pscale_blob::Version::new("1"),
    );
    assert_eq!(h.refused, [ProposeError::Invalid]);
    // A batch for a group this node does not hold is ignored.
    n.receive(&mut h, vec![]);
}

#[test]
fn a_window_whose_key_is_revoked_before_it_closes_is_dropped() {
    let (mut n, mut h) = leader();
    n.submit(&mut h, G, 10, b"a").unwrap();
    n.ciphers_mut().deks.remove(&10);
    n.close_windows(&mut h);
    assert_eq!(h.dropped, [(0, Dropped::Seal(SealError::NoKey(10)))]);
    // The next window is numbered on.
    n.ciphers_mut()
        .deks
        .insert(10, pscale_crypto::Key::from_bytes([10; 32]));
    assert_eq!(n.submit(&mut h, G, 10, b"a").unwrap(), (1, 0));
}

#[test]
fn a_window_raft_refuses_is_dropped() {
    let (mut n, mut h) = leader();
    // Past the uncommitted bound with nothing synced: Raft refuses the next entry.
    let chunk = vec![0u8; Settings::default().window_bytes];
    let mut refused = false;
    for _ in 0..1_000 {
        n.submit(&mut h, G, 10, &chunk).unwrap();
        if h.dropped.iter().any(|d| matches!(d.1, Dropped::Propose(_))) {
            refused = true;
            break;
        }
    }
    assert!(refused, "the uncommitted bound refused a window");
}

#[test]
fn a_failed_write_stops_every_group() {
    let (mut n, mut h) = leader();
    n.disk_mut().fail_next = true;
    n.submit(&mut h, G, 10, b"a").unwrap();
    n.close_windows(&mut h);
    assert!(!h.sync, "no flush started");
    let before = h.applied.len();
    n.tick(&mut h);
    settle(&mut n, &mut h);
    assert_eq!(h.applied.len(), before, "a stopped group applies nothing");
    n.receive(&mut h, vec![]);
    assert_eq!(
        n.submit(&mut h, G, 10, b"b").map(|_| ()),
        Ok(()),
        "a stopped leader still takes records; the runtime restarts the node"
    );
}

/// Two nodes of a two-voter group, messages delivered by hand.
#[test]
fn a_follower_opens_what_the_leader_applied_from_plaintext() {
    let (mut a, mut ha, mut b, mut hb) = pair();
    a.submit(&mut ha, G, 10, b"x").unwrap();
    a.submit(&mut ha, G, 20, b"y").unwrap();
    a.close_windows(&mut ha);
    exchange(&mut a, &mut ha, &mut b, &mut hb);
    a.tick(&mut ha);
    exchange(&mut a, &mut ha, &mut b, &mut hb);
    assert_eq!(ha.applied.len(), 2);
    assert_eq!(hb.applied, ha.applied, "the same records in the same order");
}

#[test]
fn a_follower_without_the_key_stops_the_group_with_a_fault() {
    let (mut a, mut ha, mut b, mut hb) = pair();
    b.ciphers_mut().deks.remove(&20);
    a.submit(&mut ha, G, 20, b"y").unwrap();
    a.close_windows(&mut ha);
    exchange(&mut a, &mut ha, &mut b, &mut hb);
    a.tick(&mut ha);
    exchange(&mut a, &mut ha, &mut b, &mut hb);
    let i = ha.proposed[0].2;
    assert_eq!(hb.faults, [(i, SealError::NoKey(20))]);
    assert!(hb.applied.is_empty());
}

/// A node with `groups` groups of voters {1, 2}; node 2 never campaigns.
#[test]
fn group_commit_one_entry_per_group_one_sync_and_one_batch_per_destination() {
    // AC-15, counted: three groups led by one node.
    const GS: [GroupId; 3] = [7, 8, 9];
    let (mut a, mut ha) = (multi(1, &GS), Rec::default());
    let (mut b, mut hb) = (multi(2, &GS), Rec::default());
    for _ in 0..3_000 {
        a.tick(&mut ha);
        b.tick(&mut hb);
        exchange(&mut a, &mut ha, &mut b, &mut hb);
    }
    for g in GS {
        assert_eq!(a.raft(g).unwrap().role(), Role::Leader, "group {g}");
    }
    let syncs = a.disk_mut().stats().syncs;
    let applied = ha.applied.len();
    for g in GS {
        for r in 0..10u8 {
            a.submit(&mut ha, g, [10, 20][r as usize % 2], &[r])
                .unwrap();
        }
    }
    ha.proposed.clear();
    a.close_windows(&mut ha);
    // One entry per group for its whole window.
    assert_eq!(ha.proposed.len(), GS.len());
    // One batch to the one other voter, carrying every group's append.
    assert_eq!(ha.sent.len(), 1);
    let groups: BTreeSet<GroupId> = ha.sent[0].1.iter().map(|e| e.group).collect();
    assert_eq!(groups, BTreeSet::from(GS));
    // One flush for all three groups: one sync asked for, one fdatasync.
    assert!(ha.sync);
    a.synced(&mut ha).unwrap();
    assert_eq!(a.disk_mut().stats().syncs, syncs + 1);
    // The follower's acknowledgements: one batch back, after its one sync.
    let batch = std::mem::take(&mut ha.sent).remove(0).1;
    let fsyncs = b.disk_mut().stats().syncs;
    b.receive(&mut hb, batch);
    assert!(hb.sent.is_empty(), "acks wait for the follower's flush");
    settle(&mut b, &mut hb);
    assert_eq!(b.disk_mut().stats().syncs, fsyncs + 1);
    assert_eq!(hb.sent.len(), 1, "one batch of acks for three groups");
    exchange(&mut a, &mut ha, &mut b, &mut hb);
    assert_eq!(ha.applied.len() - applied, 30);
    // Nothing on the commit path asked the config store (the object store).
    assert!(ha.config.is_empty() && hb.config.is_empty());
}
