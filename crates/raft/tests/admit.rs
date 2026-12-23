//! A voter that adopted for a recovery that won, and never heard so: the leader of the new epoch
//! takes it in.

mod common;

use std::collections::BTreeSet;

use bytes::Bytes;
use common::{Cluster, Faults};
use pscale_raft::{Base, Body, Membership, Message, RecoveryPhase};

const RECOVERER: u64 = 100;

fn propose(c: &mut Cluster) -> u64 {
    let l = c.elect();
    let data = Bytes::from_static(b"a");
    let (_, index) = c.raft_mut(l).propose(data).unwrap();
    c.quiesce();
    assert!(c.raft(l).commit() >= index);
    l
}

/// As `quiesce`, but what `lost` says is lost.
fn losing(c: &mut Cluster, lost: impl Fn(&Message) -> bool) {
    loop {
        c.flush_ready();
        for n in 1..=6 {
            while c.nodes[&n].raft.is_some() && c.durable(n) {}
        }
        c.flush_ready();
        c.net.retain(|m| !lost(m));
        if c.net.is_empty() {
            return;
        }
        c.deliver(0);
    }
}

/// Six voters of which 4, 5 and 6 are left and recovered, by one who goes down before those in `out`
/// hear that it won.
fn left_out(out: &[u64]) -> Cluster {
    let mut c = Cluster::with_cfg(6, 60 + out[0], Faults::none(), common::no_check_quorum);
    let l = propose(&mut c);
    // They hold one entry more, and nobody knows whether it is committed.
    let data = Bytes::from_static(b"b");
    c.raft_mut(l).propose(data).unwrap();
    losing(&mut c, |m| matches!(m.body, Body::AppendResp { .. }));
    assert!((4..=6).all(|n| n == l || c.raft(n).commit() < c.raft(n).last_index()));
    (1..=3).for_each(|n| c.crash(n));
    c.recover(RECOVERER);
    for _ in 0..50 {
        c.tick_recoverers();
        losing(&mut c, |m| {
            out.contains(&m.to) && (matches!(m.body, Body::Install { .. }) || m.epoch == 1)
        });
    }
    let r = c.recoverers.remove(&RECOVERER).unwrap();
    assert_eq!(r.phase(), RecoveryPhase::Installing);
    assert_eq!(c.record.voters, [4, 5, 6].into());
    for n in 4..=6 {
        assert_eq!(c.raft(n).epoch(), u64::from(!out.contains(&n)));
        assert_eq!(c.raft(n).promised(), 1);
    }
    c
}

#[test]
fn a_voter_that_a_recovery_did_not_reach_is_taken_in_by_its_leader() {
    // One of them is the leader that the recovery chose.
    for s in 4..=6 {
        for restarts in [false, true] {
            let mut c = left_out(&[s]);
            if restarts {
                c.crash(s);
                c.restart(s);
            }
            let writes = c.cas_log.len();
            c.tick_all(100);
            let l = propose(&mut c);
            assert_eq!(c.raft(s).epoch(), 1);
            assert_eq!(c.raft(s).membership(), c.raft(l).membership());
            assert_eq!(c.raft(s).last_index(), c.raft(l).last_index());
            assert_eq!(c.cas_log.len(), writes, "it takes no write");
            let conf = |n| c.nodes[&n].disk.hs.conf_index;
            assert_eq!(conf(s), conf(l));
            // Its voice counts, also after a restart.
            c.crash(s);
            c.restart(s);
            c.crash((4..=6).find(|n| *n != s).unwrap());
            c.tick_all(100);
            propose(&mut c);
            assert_eq!(c.raft(s).epoch(), 1);
        }
    }
}

/// The leader commits nothing before it has another voter, and the tail that they adopted may not be
/// known to be committed.
#[test]
fn a_leader_that_alone_was_told_takes_in_the_others() {
    let mut led = 0;
    for out in [[4, 5], [5, 6], [4, 6]] {
        let mut c = left_out(&out);
        // One that was not chosen to lead cannot: the others do not know it.
        let Some(l) = c.leader() else { continue };
        led += 1;
        c.tick_all(100);
        assert_eq!(propose(&mut c), l);
        assert!((4..=6).all(|n| c.raft(n).epoch() == 1));
    }
    assert_eq!(led, 1);
}

/// Its leader has nothing of its log any more, and says `Reset` where it would say `Append`.
#[test]
fn one_that_is_behind_the_purge_point_is_taken_in_too() {
    let mut c = left_out(&[6]);
    for n in [4, 5] {
        c.cut.extend([(n, 6), (6, n)]);
    }
    c.tick_all(100);
    let l = (0..5).map(|_| propose(&mut c)).last().unwrap();
    c.purge(l);
    c.quiesce();
    c.cut.clear();
    c.tick_all(100);
    propose(&mut c);
    assert!(c.resets > 0);
    assert_eq!(c.raft(6).epoch(), 1);
    assert_eq!(c.raft(6).last_index(), c.raft(l).last_index());
}

#[test]
fn it_learns_what_the_configuration_is_by_now() {
    let mut c = left_out(&[6]);
    for n in [4, 5] {
        c.cut.extend([(n, 6), (6, n)]);
    }
    c.tick_all(100);
    let l = propose(&mut c);
    let voters = c.raft(l).membership().voters.clone();
    c.raft_mut(l).change_membership(voters, [3].into()).unwrap();
    let admits = |c: &mut Cluster, from, to| {
        c.raft_mut(to).step(Message {
            from,
            to,
            term: 0,
            epoch: 0,
            body: Body::Refused { epoch: 1 },
        });
        c.flush_ready();
        let admit = |m: &Message| matches!(m.body, Body::Admit { .. });
        c.net.iter().any(admit)
    };
    c.quiesce();
    assert_eq!(c.raft(l).membership().learners, [3].into());
    assert!(!admits(&mut c, 2, l), "of the old epoch alone");
    assert!(!admits(&mut c, 6, 9 - l), "it does not lead");
    assert!(admits(&mut c, 6, l));
    c.net.clear();
    c.cut.clear();
    c.tick_all(100);
    propose(&mut c);
    assert_eq!(c.raft(6).membership(), c.raft(l).membership());
}

/// Another voter is lost with a change under way: only the one that was left out can end it.
#[test]
fn it_is_taken_in_to_end_a_change() {
    for shrinks in [false, true] {
        let mut c = left_out(&[6]);
        for n in [4, 5] {
            c.cut.extend([(n, 6), (6, n)]);
        }
        c.tick_all(100);
        let l = propose(&mut c);
        c.crash(9 - l);
        let mut voters = c.raft(l).membership().voters.clone();
        if shrinks {
            voters.remove(&(9 - l));
        }
        let learners = BTreeSet::from([3]);
        let change = c.raft_mut(l).change_membership(voters.clone(), learners);
        change.unwrap();
        c.tick_all(5);
        assert!(c.raft(l).commit() < c.raft(l).last_index());
        c.cut.clear();
        c.tick_all(100);
        assert_eq!(propose(&mut c), l);
        for n in [6, l] {
            let m = c.raft(n).membership();
            assert_eq!((&m.voters, m.is_joint()), (&voters, false));
            assert_eq!(m.learners, [3].into());
        }
    }
}

/// Who only promised may hold entries that the new epoch has not.
#[test]
fn a_voter_that_did_not_adopt_is_not_taken_in() {
    let mut c = Cluster::with_cfg(3, 70, Faults::none(), common::no_check_quorum);
    let l = propose(&mut c);
    let s = (1..=3).find(|n| *n != l).unwrap();
    // Not whom it voted for.
    let leader = 6 - l - s;
    let says = |epoch, body| Message {
        from: leader,
        to: s,
        term: 9,
        epoch,
        body,
    };
    let membership = Membership {
        voters: [1, 2, 3].into(),
        outgoing: BTreeSet::new(),
        learners: BTreeSet::new(),
    };
    let admit = Body::Admit {
        membership,
        conf_index: 1,
    };
    let beat = Body::Append {
        prev_index: 0,
        prev_term: 0,
        entries: Vec::new().into(),
        commit: 0,
        ctx: 1,
    };
    let try_all = |c: &mut Cluster, epochs: &[u64]| {
        for &epoch in epochs {
            for body in [&beat, &admit] {
                c.raft_mut(s).step(says(epoch, body.clone()));
                assert!(c.raft_mut(s).ready().messages.is_empty(), "{epoch}");
                assert_eq!(c.raft(s).epoch(), 0);
            }
        }
    };
    try_all(&mut c, &[1, 2]);
    let promise = Body::Promise { epoch: 2 };
    c.raft_mut(s).step(Message {
        from: RECOVERER,
        ..says(0, promise)
    });
    c.quiesce();
    try_all(&mut c, &[2, 3]);
    let last_index = c.raft(s).last_index();
    let adopt = Body::Adopt {
        epoch: 2,
        prev_index: last_index,
        prev_term: c.raft(s).term_at(last_index).unwrap(),
        entries: Vec::new(),
        last_index,
        recoverer: RECOVERER,
        base: None,
    };
    c.raft_mut(s).step(Message {
        from: RECOVERER,
        ..says(0, adopt)
    });
    c.quiesce();
    // Not in the epoch of another recovery.
    try_all(&mut c, &[3]);
    let base = Base {
        index: 9,
        term: 9,
        membership: Membership::new([1, 2, 3]),
        conf_index: 1,
    };
    for body in [&beat, &Body::Reset { base, ctx: 1 }] {
        c.raft_mut(s).step(says(2, body.clone()));
        let said = c.raft_mut(s).ready().messages;
        assert_eq!(said.len(), 1);
        assert_eq!((said[0].to, said[0].epoch), (leader, 0));
        assert_eq!(said[0].body, Body::Refused { epoch: 2 });
    }
    c.raft_mut(s).step(says(2, admit.clone()));
    assert_eq!((c.raft(s).epoch(), c.raft(s).term()), (2, 9));
    c.quiesce();
    let hs = &c.nodes[&s].disk.hs;
    assert_eq!((hs.epoch, hs.vote, hs.conf_index), (2, Some(leader), 1));
}
