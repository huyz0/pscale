//! One scenario per rule: AC-2, AC-3, AC-5 and AC-6 (membership is in `membership.rs`).

mod common;

use bytes::Bytes;
use common::{Cluster, Faults, deliver_only};
use pscale_raft::{Body, ProposeError, ReadError, Role};

// ---- AC-2 ----------------------------------------------------------------------------

#[test]
fn six_voters_commit_on_four_durable_copies_never_three() {
    let mut c = Cluster::new(6, 1, Faults::none());
    let l = c.elect();
    let (_, idx) = c.raft_mut(l).propose(Bytes::from_static(b"x")).unwrap();
    deliver_only(&mut c);
    let others: Vec<u64> = (1..=6).filter(|&n| n != l).collect();
    // The leader and two followers durable: three copies.
    c.durable(l);
    c.durable(others[0]);
    c.durable(others[1]);
    deliver_only(&mut c);
    assert!(
        c.raft(l).commit() < idx,
        "three copies of six do not commit"
    );
    c.durable(others[2]);
    deliver_only(&mut c);
    assert!(c.raft(l).commit() >= idx, "four copies commit");
}

#[test]
fn the_leader_counts_its_own_copy_only_once_durable() {
    let mut c = Cluster::new(6, 2, Faults::none());
    let l = c.elect();
    let (_, idx) = c.raft_mut(l).propose(Bytes::from_static(b"x")).unwrap();
    deliver_only(&mut c);
    for n in (1..=6).filter(|&n| n != l).take(3) {
        c.durable(n);
    }
    deliver_only(&mut c);
    assert!(
        c.raft(l).commit() < idx,
        "three followers without the leader's disk"
    );
    c.durable(l);
    deliver_only(&mut c);
    assert!(c.raft(l).commit() >= idx);
}

#[test]
fn a_follower_acknowledges_only_persisted_entries() {
    let mut c = Cluster::new(3, 3, Faults::none());
    let l = c.elect();
    let f = (1..=3).find(|&n| n != l).unwrap();
    c.raft_mut(l).propose(Bytes::from_static(b"x")).unwrap();
    deliver_only(&mut c);
    // Nothing durable at f: no append response from it with the new index is out.
    assert!(
        !c.net
            .iter()
            .any(|m| m.from == f && matches!(m.body, Body::AppendResp { reject: false, .. })),
        "no acknowledgement before persistence"
    );
    c.durable(f);
    assert!(
        c.net
            .iter()
            .any(|m| m.from == f && matches!(m.body, Body::AppendResp { reject: false, .. }))
    );
}

// ---- AC-3 ----------------------------------------------------------------------------

#[test]
fn a_node_partitioned_and_back_does_not_raise_the_term() {
    let mut c = Cluster::new(3, 4, Faults::none());
    let l = c.elect();
    let term = c.raft(l).term();
    let f = (1..=3).find(|&n| n != l).unwrap();
    for x in 1..=3 {
        if x != f {
            c.cut.insert((f, x));
            c.cut.insert((x, f));
        }
    }
    c.tick_all(200);
    assert_eq!(
        c.raft(f).term(),
        term,
        "pre-vote keeps the isolated node's term"
    );
    c.cut.clear();
    c.tick_all(50);
    assert_eq!(c.leader(), Some(l));
    assert_eq!(c.raft(l).term(), term, "the leader was not deposed");
}

#[test]
fn a_leader_without_a_quorum_steps_down_within_an_election_timeout() {
    let mut c = Cluster::new(3, 5, Faults::none());
    let l = c.elect();
    for x in 1..=3 {
        if x != l {
            c.cut.insert((l, x));
            c.cut.insert((x, l));
        }
    }
    let e = common::default_cfg(l).election_ticks as usize;
    let mut stepped = None;
    for t in 0..2 * e + 1 {
        c.raft_mut(l).tick();
        c.quiesce();
        if c.raft(l).role() != Role::Leader {
            stepped = Some(t);
            break;
        }
    }
    let t = stepped.expect("the isolated leader steps down");
    assert!(t <= 2 * e, "within two check periods: {t}");
}

#[test]
fn oq35_timings_are_the_defaults() {
    let c = pscale_raft::Config::new(1, 1);
    // A 10 ms tick: election [1.05 s, 2.1 s), heartbeat 150 ms, lease 0.9 s.
    assert_eq!(
        (c.election_ticks, c.heartbeat_ticks, c.lease_ticks),
        (105, 15, 90)
    );
    assert!(c.validate().is_ok());
    let mut bad = c.clone();
    bad.lease_ticks = 105;
    assert!(
        bad.validate().is_err(),
        "a lease must end before an election"
    );
    let mut bad = c.clone();
    bad.heartbeat_ticks = 200;
    assert!(bad.validate().is_err());
    let mut bad = c;
    bad.max_inflight = 0;
    assert!(bad.validate().is_err());
}

// ---- AC-5 ----------------------------------------------------------------------------

#[test]
fn leader_transfer_hands_over_and_refuses_proposals_meanwhile() {
    let mut c = Cluster::new(3, 10, Faults::none());
    let l = c.elect();
    let t = (1..=3).find(|&n| n != l).unwrap();
    // Make t lag: an entry it has not seen.
    c.cut.insert((l, t));
    c.raft_mut(l).propose(Bytes::from_static(b"a")).unwrap();
    c.quiesce();
    c.cut.clear();
    c.raft_mut(l).transfer_leader(t).unwrap();
    assert!(c.raft(l).transferring());
    assert_eq!(
        c.raft_mut(l).propose(Bytes::from_static(b"b")),
        Err(ProposeError::Transferring)
    );
    assert!(!c.raft(l).has_lease(), "lease reads stop at once");
    c.tick_all(10);
    assert_eq!(c.leader(), Some(t));
    assert_eq!(
        c.raft_mut(l).transfer_leader(l),
        Err(ProposeError::NotLeader(Some(t)))
    );
}

#[test]
fn a_transfer_that_cannot_finish_is_abandoned() {
    let mut c = Cluster::new(3, 11, Faults::none());
    let l = c.elect();
    let t = (1..=3).find(|&n| n != l).unwrap();
    assert_eq!(c.raft_mut(l).transfer_leader(l), Err(ProposeError::Invalid));
    assert_eq!(
        c.raft_mut(l).transfer_leader(99),
        Err(ProposeError::Invalid)
    );
    c.cut.insert((l, t));
    c.cut.insert((t, l));
    c.raft_mut(l).propose(Bytes::from_static(b"a")).unwrap();
    c.quiesce();
    c.raft_mut(l).transfer_leader(t).unwrap();
    let e = common::default_cfg(l).election_ticks as usize;
    for _ in 0..2 * e {
        c.raft_mut(l).tick();
        c.quiesce();
    }
    assert!(!c.raft(l).transferring());
    assert_eq!(c.raft(l).role(), Role::Leader);
    assert!(c.raft_mut(l).propose(Bytes::from_static(b"b")).is_ok());
}

#[test]
fn a_leader_that_sent_timeout_now_holds_no_lease_for_the_rest_of_its_term() {
    let mut c = Cluster::new(3, 12, Faults::none());
    let l = c.elect();
    c.tick_all(4);
    assert!(c.raft(l).has_lease());
    let t = (1..=3).find(|&n| n != l).unwrap();
    c.raft_mut(l).transfer_leader(t).unwrap();
    c.flush_ready();
    let i = c
        .net
        .iter()
        .position(|m| matches!(m.body, Body::TimeoutNow))
        .expect("the target is caught up");
    // The TimeoutNow is delayed past the transfer's abandonment.
    let late = c.net.swap_remove(i);
    let e = common::default_cfg(l).election_ticks as usize;
    for _ in 0..2 * e {
        c.raft_mut(l).tick();
        c.quiesce();
    }
    assert!(!c.raft(l).transferring());
    assert_eq!(c.raft(l).role(), Role::Leader);
    assert!(!c.raft(l).has_lease(), "a late TimeoutNow bypasses leases");
    assert_eq!(c.raft_mut(l).read_lease(9), Err(ReadError::NoLease));
    c.net.push(late);
    c.quiesce();
    assert_eq!(c.raft(t).role(), Role::Leader);
}

// ---- AC-6 ----------------------------------------------------------------------------

#[test]
fn read_index_waits_for_a_quorum_and_lease_reads_only_inside_the_lease() {
    let mut c = Cluster::new(3, 12, Faults::none());
    let l = c.elect();
    let others: Vec<u64> = (1..=3).filter(|&n| n != l).collect();
    for &o in &others {
        c.cut.insert((l, o));
        c.cut.insert((o, l));
    }
    c.raft_mut(l).read_index(7).unwrap();
    c.quiesce();
    assert!(c.reads.is_empty(), "no quorum confirmed yet");
    c.cut.clear();
    c.tick_all(4);
    assert!(
        c.reads.contains(&(l, 7)),
        "served once a quorum answers: {:?}",
        c.reads
    );
    c.raft_mut(l).read_index(8).unwrap();
    assert!(!c.reads.contains(&(l, 8)));
    c.quiesce();
    assert!(c.reads.contains(&(l, 8)));

    // The lease: valid after acknowledged heartbeats, gone after lease_ticks of silence.
    c.tick_all(4);
    assert!(c.raft(l).has_lease());
    assert!(c.raft_mut(l).read_lease(9).is_ok());
    for &o in &others {
        c.cut.insert((l, o));
        c.cut.insert((o, l));
    }
    let lease = common::default_cfg(l).lease_ticks as usize;
    for _ in 0..lease + 1 {
        c.raft_mut(l).tick();
        c.quiesce();
    }
    assert_eq!(c.raft_mut(l).read_lease(10), Err(ReadError::NoLease));
    assert!(matches!(
        c.raft_mut(others[0]).read_lease(1),
        Err(ReadError::NotLeader(_))
    ));
    assert!(matches!(
        c.raft_mut(others[0]).read_index(1),
        Err(ReadError::NotLeader(_))
    ));
}

#[test]
fn the_lease_ends_exactly_lease_ticks_after_the_last_acknowledged_heartbeat_was_sent() {
    let mut c = Cluster::new(3, 13, Faults::none());
    let l = c.elect();
    let lease = common::default_cfg(l).lease_ticks;
    // A ReadIndex heartbeat sent now and acknowledged at once.
    c.raft_mut(l).read_index(1).unwrap();
    c.quiesce();
    let sent = c.raft(l).now();
    for o in (1..=3).filter(|&n| n != l) {
        c.cut.insert((l, o));
        c.cut.insert((o, l));
    }
    for _ in 1..lease {
        c.raft_mut(l).tick();
        c.quiesce();
    }
    assert_eq!(c.raft(l).now(), sent + lease - 1);
    assert!(
        c.raft(l).has_lease(),
        "held through the last tick of the lease"
    );
    c.raft_mut(l).tick();
    assert_eq!(c.raft(l).now(), sent + lease);
    assert!(!c.raft(l).has_lease(), "gone at sent + lease_ticks");
}

#[test]
fn the_old_leaders_lease_ends_before_a_new_leader_is_elected() {
    for seed in 0..50 {
        let mut c = Cluster::new(3, 100 + seed, Faults::none());
        let l = c.elect();
        c.tick_all(4);
        assert!(c.raft(l).has_lease());
        for x in 1..=3 {
            if x != l {
                c.cut.insert((l, x));
                c.cut.insert((x, l));
            }
        }
        for _ in 0..1000 {
            c.tick_all(1);
            let others = (1..=3).filter(|&n| n != l);
            if others.into_iter().any(|n| c.raft(n).role() == Role::Leader) {
                assert!(
                    !c.raft(l).has_lease(),
                    "seed {seed}: two leaders could serve reads"
                );
                break;
            }
        }
    }
}

#[test]
fn a_restarted_voter_does_not_break_the_lease_it_acknowledged() {
    // The leader keeps `a` and loses `b`; `a` crashes late and restarts with no leader known.
    // Granting `b` its vote at once would elect `b` inside the old leader's lease.
    for seed in 0..100 {
        let mut c = Cluster::new(3, 300 + seed, Faults::none());
        let l = c.elect();
        c.tick_all(4);
        let others: Vec<u64> = (1..=3).filter(|&n| n != l).collect();
        let (a, b) = (others[0], others[1]);
        c.cut.insert((l, b));
        c.cut.insert((b, l));
        let crash_at = 10 + seed % 15;
        for t in 0..400 {
            if t == crash_at {
                c.crash(a);
                c.restart(a);
                // The leader's heartbeats to `a` are lost from now on.
                c.cut.insert((l, a));
            }
            c.tick_all(1);
            if c.raft(b).role() == Role::Leader {
                assert!(
                    !c.raft(l).has_lease(),
                    "seed {seed}: elected inside the old leader's lease"
                );
                break;
            }
        }
    }
}

#[test]
fn a_late_ack_extends_the_lease_from_the_heartbeat_it_answers_not_a_later_one() {
    let mut c = Cluster::new(3, 14, Faults::none());
    let l = c.elect();
    c.quiesce();
    let lease = common::default_cfg(l).lease_ticks;
    // Heartbeat one goes out; the followers' answers are held back.
    c.raft_mut(l).read_index(1).unwrap();
    c.flush_ready();
    let first = c.raft(l).now();
    let beats: Vec<_> = std::mem::take(&mut c.net);
    for m in beats {
        c.net.push(m);
        c.deliver(0);
    }
    settle_writes(&mut c);
    let held: Vec<_> = std::mem::take(&mut c.net);
    assert!(!held.is_empty(), "the followers answered");
    // Heartbeat two goes out three ticks later and is lost.
    for _ in 0..3 {
        c.raft_mut(l).tick();
    }
    c.raft_mut(l).read_index(2).unwrap();
    c.flush_ready();
    c.net.clear();
    // The answers to heartbeat one arrive now: the lease runs from heartbeat one.
    for m in held {
        c.net.push(m);
        c.deliver(0);
    }
    c.flush_ready();
    c.net.clear();
    for o in (1..=3).filter(|&n| n != l) {
        c.cut.insert((l, o));
        c.cut.insert((o, l));
    }
    assert!(c.raft(l).has_lease());
    while c.raft(l).now() < first + lease - 1 {
        c.raft_mut(l).tick();
        c.quiesce();
    }
    assert!(c.raft(l).has_lease());
    c.raft_mut(l).tick();
    assert!(
        !c.raft(l).has_lease(),
        "the lease ends lease_ticks after heartbeat one was sent"
    );
}

/// Completes every pending write, without delivering anything.
fn settle_writes(c: &mut Cluster) {
    for _ in 0..10 {
        c.flush_ready();
        for id in 1..=3 {
            while c.durable(id) {}
        }
    }
}
