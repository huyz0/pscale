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
    assert_eq!((n.applied(G), n.applied(99)), (Some(i), None));
    assert!(n.recoverer(G).is_none());
    n.purge(&mut h, G, i);
    settle(&mut n, &mut h);
    assert_eq!(n.raft(G).unwrap().first_index(), i + 1);
    n.purge(&mut h, 99, i);
    // The next window is numbered on, and its flush carries the purge point.
    assert_eq!(n.submit(&mut h, G, 10, b"c").unwrap(), (1, 0));
    n.close_windows(&mut h);
    settle(&mut n, &mut h);
    let s = Settings {
        raft: pscale_raft::Config::new(1, G),
        ..Settings::default()
    };
    let c = common::keys::TestCiphers::new(1, [10, 20], Default::default());
    let n = pscale_txlog::Node::open(1, n.into_disk(), c, s, pscale_sim::Entropy::new(1)).unwrap();
    assert_eq!(
        n.raft(G).unwrap().first_index(),
        i + 1,
        "the purge survives a reopen"
    );
}

#[test]
fn windows_in_flight_together_all_apply_and_none_is_dropped() {
    let (mut n, mut h) = leader();
    for r in [b"a", b"b", b"c"] {
        n.submit(&mut h, G, 10, r).unwrap();
        n.close_windows(&mut h);
    }
    assert_eq!(h.proposed.len(), 3);
    settle(&mut n, &mut h);
    assert_eq!(h.applied.len(), 3);
    assert!(h.dropped.is_empty(), "{:?}", h.dropped);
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
    // Windows are numbered on, proposed or dropped alike.
    let seqs: Vec<u64> = h.proposed.iter().map(|p| p.0).collect();
    assert_eq!(seqs, (0..seqs.len() as u64).collect::<Vec<_>>());
    assert_eq!(h.dropped[0].0, seqs.len() as u64);
    let (w, _) = n.submit(&mut h, G, 10, b"x").unwrap();
    assert_eq!(w, seqs.len() as u64 + 1);
}

#[test]
fn a_failed_write_stops_every_group() {
    let (mut n, mut h) = leader();
    n.disk_mut().fail_next = true;
    n.submit(&mut h, G, 10, b"a").unwrap();
    assert!(!n.failed());
    n.close_windows(&mut h);
    assert!(!h.sync, "no flush started");
    assert!(n.failed(), "and the host can tell why");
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

#[test]
fn a_leader_whose_sync_fails_stops_so_its_follower_campaigns() {
    let (mut a, mut ha, mut b, mut hb) = pair();
    a.disk_mut().fail_after_write = true;
    a.submit(&mut ha, G, 10, b"a").unwrap();
    a.close_windows(&mut ha);
    assert!(std::mem::take(&mut ha.sync), "the flush is written");
    assert!(a.synced(&mut ha).is_err());
    // Stopped, it sends no heartbeat, so the follower's election runs out.
    for _ in 0..2_000 {
        a.tick(&mut ha);
        b.tick(&mut hb);
        exchange(&mut a, &mut ha, &mut b, &mut hb);
    }
    // Two voters: b cannot win without a, but it stops following it.
    assert_ne!(b.raft(G).unwrap().role(), Role::Follower, "b campaigns");
    ha.sent.clear();
    a.tick(&mut ha);
    assert!(ha.sent.is_empty(), "a stopped leader sends nothing");
    assert!(ha.applied.is_empty());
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
fn a_window_interleaving_databases_applies_in_one_order_on_leader_and_follower() {
    let (mut a, mut ha, mut b, mut hb) = pair();
    for (db, r) in [(10, b"a"), (20, b"b"), (10, b"c")] {
        a.submit(&mut ha, G, db, r).unwrap();
    }
    a.close_windows(&mut ha);
    exchange(&mut a, &mut ha, &mut b, &mut hb);
    a.tick(&mut ha);
    exchange(&mut a, &mut ha, &mut b, &mut hb);
    let order: Vec<_> = ha.applied.iter().map(|r| (r.1, r.2)).collect();
    assert_eq!(
        order,
        [(0, 10), (2, 10), (1, 20)],
        "by database, then ordinal"
    );
    assert_eq!(hb.applied, ha.applied);
}

#[test]
fn a_follower_without_a_databases_key_parks_it_and_the_group_goes_on() {
    let (mut a, mut ha, mut b, mut hb) = pair();
    b.ciphers_mut().revoke(20);
    a.submit(&mut ha, G, 20, b"y").unwrap();
    a.submit(&mut ha, G, 10, b"x").unwrap();
    a.close_windows(&mut ha);
    exchange(&mut a, &mut ha, &mut b, &mut hb);
    a.tick(&mut ha);
    exchange(&mut a, &mut ha, &mut b, &mut hb);
    let i = ha.proposed[0].2;
    assert_eq!(hb.parked, [(i, 20)]);
    assert!(hb.faults.is_empty());
    let tens: Vec<_> = ha.applied.iter().filter(|r| r.2 == 10).cloned().collect();
    assert_eq!(hb.applied, tens, "database 10 applies as on the leader");
    // The group goes on: the next window, with no record of 20, applies in full.
    a.submit(&mut ha, G, 10, b"z").unwrap();
    a.close_windows(&mut ha);
    for _ in 0..2 {
        exchange(&mut a, &mut ha, &mut b, &mut hb);
        a.tick(&mut ha);
    }
    exchange(&mut a, &mut ha, &mut b, &mut hb);
    assert_eq!(hb.applied.last().map(|r| &r.3[..]), Some(&b"z"[..]));
    assert_eq!(hb.parked.len(), 1);
}

#[test]
fn a_follower_that_does_not_know_a_databases_key_yet_stops_the_group() {
    // Unknown, not revoked: the records may be durable nowhere but the log, so they are
    // never skipped.
    let (mut a, mut ha, mut b, mut hb) = pair();
    b.ciphers_mut().deks.remove(&20);
    a.submit(&mut ha, G, 20, b"y").unwrap();
    a.submit(&mut ha, G, 10, b"x").unwrap();
    a.close_windows(&mut ha);
    exchange(&mut a, &mut ha, &mut b, &mut hb);
    a.tick(&mut ha);
    exchange(&mut a, &mut ha, &mut b, &mut hb);
    let i = ha.proposed[0].2;
    assert_eq!(hb.faults, [(i, SealError::NoKey(20))]);
    assert!(hb.applied.is_empty() && hb.parked.is_empty());
}

#[test]
fn a_follower_that_cannot_authenticate_an_entry_stops_the_group_with_a_fault() {
    let (mut a, mut ha, mut b, mut hb) = pair();
    // Same database, different key: the tag fails, which is damage, not revocation.
    b.ciphers_mut()
        .deks
        .insert(20, pscale_crypto::Key::from_bytes([9; 32]));
    a.submit(&mut ha, G, 20, b"y").unwrap();
    a.close_windows(&mut ha);
    exchange(&mut a, &mut ha, &mut b, &mut hb);
    a.tick(&mut ha);
    exchange(&mut a, &mut ha, &mut b, &mut hb);
    let i = ha.proposed[0].2;
    assert_eq!(hb.faults, [(i, SealError::Auth { segment: 0 })]);
    assert!(hb.applied.is_empty() && hb.parked.is_empty());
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

/// Three nodes; messages to or from a node in `cut` are lost.
fn route(ns: &mut [(common::solo::N, Rec)], cut: &[usize]) {
    for _ in 0..50 {
        let mut moved = false;
        for i in 0..ns.len() {
            settle(&mut ns[i].0, &mut ns[i].1);
            for (to, batch) in std::mem::take(&mut ns[i].1.sent) {
                let j = (to - 1) as usize;
                if cut.contains(&i) || cut.contains(&j) {
                    continue;
                }
                moved = true;
                let (n, h) = &mut ns[j];
                n.receive(h, batch);
            }
        }
        if !moved {
            return;
        }
    }
}

fn lead(ns: &mut [(common::solo::N, Rec)], cut: &[usize]) -> usize {
    for _ in 0..5_000 {
        for (n, h) in ns.iter_mut() {
            n.tick(h);
        }
        route(ns, cut);
        let l = (0..ns.len())
            .filter(|i| !cut.contains(i))
            .find(|&i| ns[i].0.raft(G).unwrap().role() == Role::Leader);
        if let Some(l) = l {
            // Past the new leader's lease, so it takes writes.
            for _ in 0..200 {
                for (n, h) in ns.iter_mut() {
                    n.tick(h);
                }
                route(ns, cut);
            }
            return l;
        }
    }
    panic!("no leader");
}

#[test]
fn a_window_overwritten_by_a_later_leader_is_dropped() {
    let mut ns: Vec<_> = (1..=3)
        .map(|id| (node(id, &[1, 2, 3]), Rec::default()))
        .collect();
    let old = lead(&mut ns, &[]);
    // The old leader's window never leaves it.
    let (n, h) = &mut ns[old];
    n.submit(h, G, 10, b"lost").unwrap();
    n.close_windows(h);
    settle(n, h);
    h.sent.clear();
    let (_, t, i) = h.proposed[0];
    let new = lead(&mut ns, &[old]);
    // The old leader rejoins: the new leader's first entry replaces its entry at `i`, and
    // the window is dropped as that entry commits, before any later one.
    for _ in 0..300 {
        for (n, h) in ns.iter_mut() {
            n.tick(h);
        }
        route(&mut ns, &[]);
    }
    let last = ns[old].0.raft(G).unwrap().commit();
    assert_eq!(last, i, "nothing past the overwriting entry committed yet");
    assert_eq!(
        ns[old].1.dropped,
        [(0, Dropped::Overwritten)],
        "entry ({t}, {i})"
    );
    let (n, h) = &mut ns[new];
    n.submit(h, G, 20, b"kept").unwrap();
    n.close_windows(h);
    for _ in 0..50 {
        for (n, h) in ns.iter_mut() {
            n.tick(h);
        }
        route(&mut ns, &[]);
    }
    let h = &ns[old].1;
    assert_eq!(h.dropped.len(), 1);
    assert!(h.applied.iter().all(|r| &r.3[..] != b"lost"));
    assert!(h.applied.iter().any(|r| &r.3[..] == b"kept"));
}

#[test]
fn an_open_window_is_dropped_when_its_leader_steps_down() {
    let mut ns: Vec<_> = (1..=3)
        .map(|id| (node(id, &[1, 2, 3]), Rec::default()))
        .collect();
    let old = lead(&mut ns, &[]);
    let (n, h) = &mut ns[old];
    n.submit(h, G, 10, b"open").unwrap();
    let new = lead(&mut ns, &[old]);
    for _ in 0..50 {
        for (n, h) in ns.iter_mut() {
            n.tick(h);
        }
        route(&mut ns, &[]);
    }
    let (n, h) = &mut ns[old];
    assert_ne!(n.raft(G).unwrap().role(), Role::Leader);
    let _ = new;
    assert!(
        matches!(
            h.dropped[..],
            [(0, Dropped::Propose(ProposeError::NotLeader(_)))]
        ),
        "{:?}",
        h.dropped
    );
    // Nothing of it is ever proposed or applied anywhere.
    assert!(h.proposed.is_empty());
    assert!(
        ns.iter()
            .all(|(_, h)| h.applied.iter().all(|r| &r.3[..] != b"open"))
    );
}

/// AC-43: a member that is away holds the log for as long as what it lacks is within the bound, to the
/// byte, and no longer; nor does one that lacks what is gone already.
#[test]
fn the_log_waits_for_a_member_up_to_the_bound() {
    // What two windows take, of which the member lacks one, then both.
    let all = [1, 2, 3];
    let run = |retained: usize| {
        let mut ns: Vec<_> = (1..=3)
            .map(|id| (common::solo::keeping(id, &all, retained), Rec::default()))
            .collect();
        let l = lead(&mut ns, &[]);
        let away = [(l + 1) % 3];
        let had = ns[l].0.raft(G).unwrap().last_index();
        let mut held = Vec::new();
        for _ in 0..2 {
            let (n, h) = &mut ns[l];
            n.submit(h, G, 10, &[7; 100]).unwrap();
            n.close_windows(h);
            route(&mut ns, &away);
            let n = &ns[l].0;
            let needed = n.applied(G).unwrap() + 1;
            assert_eq!(needed, n.raft(G).unwrap().last_index() + 1);
            let lacks = n.raft(G).unwrap().bytes(had + 1, needed - 1);
            held.push((lacks, n.purge_below(G, needed).unwrap() == needed));
        }
        // Purged beyond it, the log is kept for it no more, however little is left.
        let (n, h) = &mut ns[l];
        n.purge(h, G, had + 1);
        let needed = n.applied(G).unwrap() + 1;
        assert_eq!(n.purge_below(G, needed), Some(needed));
        held
    };
    let held = run(usize::MAX);
    let ((one, a), (two, b)) = (held[0], held[1]);
    assert!(0 < one && one < two && !a && !b, "{held:?}");
    for (retained, gone) in [
        (one - 1, [true, true]),
        (one, [false, true]),
        (two - 1, [false, true]),
        (two, [false, false]),
    ] {
        assert_eq!(
            run(retained).iter().map(|h| h.1).collect::<Vec<_>>(),
            gone,
            "{retained}"
        );
    }
}
