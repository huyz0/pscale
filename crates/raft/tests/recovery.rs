//! One scenario per rule: AC-7 to AC-9, the promise, recovery and the bounds. These run
//! without check-quorum, so that a voter still hearing a leader takes a promise; with it, the
//! refusal is `edges.rs`'s.

mod common;

use std::collections::BTreeSet;

use bytes::Bytes;
use common::{Cluster, Faults, set};
use pscale_raft::{Body, EntryKind, ProposeError, ReadError, RecoveryPhase, Role};

// ---- AC-7 ----------------------------------------------------------------------------

#[test]
fn a_promised_leader_stops_and_the_promise_refuses_the_old_epoch() {
    let mut c = Cluster::with_cfg(6, 13, Faults::none(), common::no_check_quorum);
    let l = c.elect();
    let r = common::claimed(100, c.record.clone(), 5, 10);
    c.add_recoverer(100, r);
    // Deliver only the promise to the leader and make it durable.
    let i = c.net.iter().position(|m| m.to == l).unwrap();
    c.deliver(i);
    c.flush_ready();
    assert_eq!(c.raft(l).promised(), 1);
    assert_ne!(
        c.raft(l).role(),
        Role::Leader,
        "the promise stops the promiser leading"
    );
    assert!(c.raft_mut(l).propose(Bytes::from_static(b"x")).is_err());
    // The report waits for the promise to be durable.
    assert!(
        !c.net
            .iter()
            .any(|m| m.from == l && matches!(m.body, Body::Report { .. }))
    );
    c.durable(l);
    assert!(
        c.net
            .iter()
            .any(|m| m.from == l && matches!(m.body, Body::Report { .. }))
    );
    // Old-epoch votes and appends are refused: it campaigns no more, and a term-raising
    // vote from epoch 0 changes nothing.
    let term = c.raft(l).term();
    let other = (1..=6).find(|&n| n != l).unwrap();
    c.raft_mut(l).step(pscale_raft::Message {
        from: other,
        to: l,
        term: term + 5,
        epoch: 0,
        body: Body::Vote {
            last_term: 99,
            last_index: 99,
            transfer: true,
        },
    });
    assert_eq!(c.raft(l).term(), term);
    for _ in 0..500 {
        c.raft_mut(l).tick();
    }
    assert_ne!(c.raft(l).role(), Role::Candidate);
}

// ---- AC-8 ----------------------------------------------------------------------------

fn commit_some(c: &mut Cluster, n: usize) {
    let l = c.elect();
    for _ in 0..n {
        c.raft_mut(l).propose(Bytes::from_static(b"v")).unwrap();
    }
    c.quiesce();
}

#[test]
fn recovery_after_az_plus_one_keeps_every_acknowledged_commit() {
    let mut c = Cluster::with_cfg(6, 14, Faults::none(), common::no_check_quorum);
    commit_some(&mut c, 5);
    let acked = c.acked.clone();
    assert!(!acked.is_empty());
    let l = c.leader().unwrap();
    // AZ+1: the leader and two more lost.
    let lost: Vec<u64> = std::iter::once(l)
        .chain((1..=6).filter(|&n| n != l).take(2))
        .collect();
    for &n in &lost {
        c.crash(n);
    }
    c.recover(100);
    for _ in 0..200 {
        c.tick_recoverers();
        c.quiesce();
        if c.recoverers[&100].phase() == RecoveryPhase::Done {
            break;
        }
    }
    assert_eq!(c.recoverers[&100].phase(), RecoveryPhase::Done);
    assert_eq!(c.record.epoch, 1);
    assert_eq!(c.record.voters.len(), 3);
    let nl = c.leader().expect("the recovery installed a leader");
    assert!(!lost.contains(&nl));
    // No read before one lease since the promises.
    assert_eq!(c.raft_mut(nl).read_lease(1), Err(ReadError::NoLease));
    c.raft_mut(nl).read_index(2).unwrap();
    c.quiesce();
    assert!(
        !c.reads.contains(&(nl, 2)),
        "ReadIndex waits for the lease too"
    );
    for (i, (t, d)) in &acked {
        let e = c.raft(nl).entry(*i).expect("acked entry survives");
        assert_eq!((&e.term, &e.data), (t, d));
    }
    // Nor a write: the old leader may still hold a lease on its side (AZ safety §2 rule 6).
    assert_eq!(
        c.raft_mut(nl).propose(Bytes::from_static(b"early")),
        Err(ProposeError::Starting)
    );
    c.tick_all(20);
    assert!(
        c.reads.contains(&(nl, 2)),
        "the held ReadIndex is served after the lease"
    );
    // The new configuration commits on 2 of 3.
    let (_, idx) = c
        .raft_mut(nl)
        .propose(Bytes::from_static(b"after"))
        .unwrap();
    c.quiesce();
    assert!(c.raft(nl).commit() >= idx);
    assert!(
        c.raft_mut(nl).read_lease(3).is_ok(),
        "reads resume after the lease"
    );
}

#[test]
fn fewer_than_three_survivors_are_never_recovered() {
    let mut c = Cluster::with_cfg(6, 15, Faults::none(), common::no_check_quorum);
    commit_some(&mut c, 2);
    for n in 1..=4 {
        c.crash(n);
    }
    c.recover(100);
    assert_eq!(c.recoverers[&100].min_promises(), 3);
    for _ in 0..100 {
        c.tick_recoverers();
        c.quiesce();
    }
    assert_eq!(c.recoverers[&100].phase(), RecoveryPhase::Asking);
    assert_eq!(c.record.claimed, 0, "nothing was claimed");
    assert!((5..=6).all(|n| c.raft(n).promised() == 0), "nor promised");
}

#[test]
fn racing_recoverers_cannot_both_install_and_a_loser_cannot_adopt_late() {
    let mut c = Cluster::with_cfg(6, 16, Faults::none(), common::no_check_quorum);
    commit_some(&mut c, 3);
    let l = c.leader().unwrap();
    let lost: Vec<u64> = std::iter::once(l)
        .chain((1..=6).filter(|&n| n != l).take(2))
        .collect();
    for &n in &lost {
        c.crash(n);
    }
    c.recover(100);
    c.recover(101);
    for _ in 0..300 {
        c.tick_recoverers();
        c.quiesce();
    }
    // One claims and installs, the other never gets past its claim.
    let of = |ok| c.cas_log.iter().filter(|r| r.0 >= 100 && r.1 == ok).count();
    assert_eq!((of(true), of(false)), (2, 1), "{:?}", c.cas_log);
    assert_eq!(c.record.epoch, 1);
    let nl = c.leader().unwrap();
    c.tick_all(20);
    let (_, idx) = c.raft_mut(nl).propose(Bytes::from_static(b"new")).unwrap();
    c.quiesce();
    assert!(c.raft(nl).commit() >= idx);
    // A late adopt of epoch 1 from either recoverer changes no installed survivor.
    for &s in &c.record.voters.clone() {
        let before = c.raft(s).last_index();
        c.raft_mut(s).step(pscale_raft::Message {
            from: 101,
            to: s,
            term: 0,
            epoch: 0,
            body: Body::Adopt {
                epoch: 1,
                prev_index: 0,
                prev_term: 0,
                entries: Vec::new(),
                last_index: 0,
                recoverer: 101,
                base: None,
            },
        });
        c.flush_ready();
        assert_eq!(c.raft(s).last_index(), before, "survivor {s} kept its log");
    }
}

#[test]
fn recovery_counts_promises_in_the_outgoing_set_while_joint() {
    let mut c = Cluster::with_cfg(6, 17, Faults::none(), common::no_check_quorum);
    commit_some(&mut c, 1);
    c.record.voters = set(&[1, 2, 3, 4, 5, 6, 7, 8, 9]);
    c.record.outgoing = set(&[1, 2, 3, 4, 5, 6]);
    let r = common::claimed(100, c.record.clone(), 5, 10);
    assert_eq!(r.min_promises(), 3);
    let msgs: BTreeSet<u64> = {
        let mut r = r;
        r.take_messages().iter().map(|m| m.to).collect()
    };
    assert_eq!(
        msgs,
        set(&[1, 2, 3, 4, 5, 6]),
        "promises go to the outgoing set"
    );
}

// ---- AC-9 ----------------------------------------------------------------------------

#[test]
fn proposals_past_the_uncommitted_bound_back_off() {
    fn cfg(id: u64) -> pscale_raft::Config {
        let mut c = common::default_cfg(id);
        c.max_uncommitted_bytes = 1_000;
        c.max_append_bytes = 300;
        c
    }
    let mut c = Cluster::with_cfg(3, 18, Faults::none(), cfg);
    let l = c.elect();
    for x in 1..=3 {
        if x != l {
            c.cut.insert((l, x));
        }
    }
    let mut refused = false;
    for _ in 0..20 {
        match c.raft_mut(l).propose(Bytes::from(vec![0u8; 100])) {
            Ok(_) => {}
            Err(ProposeError::Backpressure) => {
                refused = true;
                break;
            }
            Err(e) => panic!("{e:?}"),
        }
    }
    assert!(refused);
    assert!(c.raft(l).uncommitted_bytes() <= 1_000);
    c.quiesce();
    c.cut.clear();
    // Appends carry at most max_append_bytes.
    c.tick_all(5);
    let rd = c.raft_mut(l).ready();
    for m in rd.messages {
        if let Body::Append { entries, .. } = &m.body
            && entries.len() > 1
        {
            let size: usize = entries.iter().map(|e| e.size()).sum();
            assert!(size <= 300, "append of {size} bytes");
        }
    }
    c.quiesce();
    c.tick_all(20);
    assert!(
        c.raft_mut(l).propose(Bytes::from(vec![0u8; 100])).is_ok(),
        "room after commit"
    );
}

#[test]
fn a_follower_behind_the_purge_point_is_reported_and_begins_anew() {
    let mut c = Cluster::with_cfg(3, 19, Faults::none(), common::no_check_quorum);
    let l = c.elect();
    let f = (1..=3).find(|&n| n != l).unwrap();
    c.crash(f);
    for _ in 0..5 {
        c.raft_mut(l).propose(Bytes::from_static(b"p")).unwrap();
    }
    c.quiesce();
    c.tick_all(1);
    let commit = c.raft(l).commit();
    c.purge(l);
    assert_eq!(c.raft(l).first_index(), commit + 1);
    c.restart(f);
    let mut behind = false;
    for _ in 0..30 {
        let ids: Vec<u64> = (1..=3).collect();
        for id in ids {
            c.raft_mut(id).tick();
        }
        let rd = c.raft_mut(l).ready();
        behind |= rd.behind.contains(&f);
        c.net.extend(rd.messages);
        c.quiesce();
    }
    assert!(behind, "the lagging follower is reported");
    let (leader, follower) = (c.raft(l), c.raft(f));
    assert_eq!(follower.last_index(), leader.last_index());
    assert_eq!(
        follower.first_index(),
        commit + 1,
        "it lacks what the leader lacks"
    );
    assert_eq!(leader.matched(f), Some(leader.last_index()));
    // Its own copy counts from then on, and is there after a crash.
    c.crash(f);
    c.restart(f);
    assert_eq!(c.raft(f).first_index(), commit + 1);
    assert_eq!(c.raft(f).commit(), commit);
}

#[test]
fn config_entries_apply_on_commit_and_survive_restart() {
    let mut c = Cluster::with_cfg(4, 20, Faults::none(), common::no_check_quorum);
    let l = c.elect();
    let f = (1..=4).find(|&n| n != l).unwrap();
    c.raft_mut(l)
        .change_membership(set(&[1, 2, 3, 4]), set(&[9]))
        .unwrap();
    c.quiesce();
    c.tick_all(3);
    assert!(c.raft(f).membership().learners.contains(&9));
    c.crash(f);
    c.restart(f);
    assert!(c.raft(f).membership().learners.contains(&9));
    let kinds = (1..=c.raft(l).last_index())
        .filter(|&i| {
            matches!(
                c.raft(l).entry(i).map(|e| &e.kind),
                Some(EntryKind::Config(_))
            )
        })
        .count();
    assert_eq!(kinds, 1, "a learner-only change is one entry");
}

#[cfg(feature = "mutants")]
#[test]
fn without_the_binding_a_racing_recoverer_rewrites_an_adopted_survivor() {
    fn cfg(id: u64) -> pscale_raft::Config {
        let mut c = common::no_check_quorum(id);
        c.rules.promise_binding = false;
        c
    }
    let mut c = Cluster::with_cfg(3, 6, Faults::none(), cfg);
    commit_some(&mut c, 2);
    let l = c.leader().unwrap();
    let s = (1..=3).find(|&n| n != l).unwrap();
    let send = |c: &mut Cluster, from: u64, body: Body| {
        c.raft_mut(s).step(pscale_raft::Message {
            from,
            to: s,
            term: 0,
            epoch: 0,
            body,
        });
    };
    send(&mut c, 100, Body::Promise { epoch: 1 });
    c.quiesce();
    let last = c.raft(s).last_index();
    let lt = c.raft(s).term_at(last).unwrap();
    // Adopted for 100: bound to it.
    send(
        &mut c,
        100,
        Body::AdoptFrom {
            epoch: 1,
            last_term: lt,
            last_index: last,
            targets: vec![(s, last)],
            recoverer: 100,
        },
    );
    c.quiesce();
    // 101, racing for the same epoch, chose a shorter log.
    send(&mut c, 101, Body::Promise { epoch: 1 });
    send(
        &mut c,
        101,
        Body::Adopt {
            epoch: 1,
            prev_index: 0,
            prev_term: 0,
            entries: Vec::new(),
            last_index: 0,
            recoverer: 101,
            base: None,
        },
    );
    assert!(
        c.raft(s).last_index() < last,
        "the unbound survivor took the loser's log"
    );
}

#[test]
fn a_lagging_survivor_adopts_the_chosen_log_before_the_install() {
    let mut c = Cluster::with_cfg(6, 21, Faults::none(), common::no_check_quorum);
    let l = c.elect();
    let others: Vec<u64> = (1..=6).filter(|&n| n != l).collect();
    let lag = others[0];
    // `lag` misses the last commits: they are acknowledged on four other copies.
    c.cut.insert((l, lag));
    c.cut.insert((lag, l));
    commit_some(&mut c, 4);
    let acked = c.acked.clone();
    assert!(c.raft(lag).last_index() < *acked.keys().next_back().unwrap());
    // The leader and two of the copies are lost; `lag` survives with the last copy holder.
    for &n in [l, others[1], others[2]].iter() {
        c.crash(n);
    }
    c.cut.clear();
    c.recover(100);
    for _ in 0..300 {
        c.tick_recoverers();
        c.quiesce();
    }
    assert_eq!(c.recoverers[&100].phase(), RecoveryPhase::Done);
    assert!(c.record.voters.contains(&lag), "the laggard is a survivor");
    for (i, (t, d)) in &acked {
        let e = c.raft(lag).entry(*i).expect("adopted");
        assert_eq!((&e.term, &e.data), (t, d));
    }
}
