//! A voter whose promise came to nothing: the leader of its group writes the config record again, so
//! that the recovery can install nothing any more, and takes the voter back.

mod common;

use bytes::Bytes;
use common::{Cluster, Faults};
use pscale_raft::{Body, Message, Role};

const RECOVERER: u64 = 100;

fn msg(from: u64, to: u64, body: Body) -> Message {
    Message {
        from,
        to,
        term: 0,
        epoch: 0,
        body,
    }
}

fn propose(c: &mut Cluster, l: u64) {
    let data = Bytes::from_static(b"a");
    c.raft_mut(l).propose(data).unwrap();
    c.quiesce();
}

/// The whole log of `s`, as a recovery that chose it has it adopted.
fn adopt(c: &Cluster, s: u64, epoch: u64) -> Message {
    let r = c.raft(s);
    let last_index = r.last_index();
    let body = Body::Adopt {
        epoch,
        prev_index: last_index,
        prev_term: r.term_at(last_index).unwrap(),
        entries: Vec::new(),
        last_index,
        recoverer: RECOVERER,
        base: None,
    };
    msg(RECOVERER, s, body)
}

fn deliver(c: &mut Cluster, m: Message) {
    c.raft_mut(m.to).step(m);
    c.quiesce();
}

/// Three voters with a leader, and a follower that promised `epoch` and adopted for it.
fn bound(seed: u64, epoch: u64) -> (Cluster, u64, u64) {
    let mut c = Cluster::with_cfg(3, seed, Faults::none(), common::no_check_quorum);
    let l = c.elect();
    propose(&mut c, l);
    let s = (1..=3).find(|&n| n != l).unwrap();
    deliver(&mut c, msg(RECOVERER, s, Body::Promise { epoch }));
    let m = adopt(&c, s, epoch);
    deliver(&mut c, m);
    assert_eq!(c.raft(s).promised(), epoch);
    (c, l, s)
}

#[test]
fn the_leader_takes_a_voter_back_that_a_recovery_left_with_a_promise() {
    let (mut c, l, s) = bound(50, 1);
    let writes = c.cas_log.len();
    propose(&mut c, l);
    assert!(c.raft(s).last_index() < c.raft(l).last_index(), "bound");
    c.tick_all(20);
    propose(&mut c, l);
    assert_eq!(c.raft(l).matched(s), Some(c.raft(l).last_index()));
    assert_eq!(c.raft(s).last_index(), c.raft(l).last_index());
    assert_eq!(c.cas_log.len(), writes + 1, "the record is written once");
    assert_eq!(c.cas_log.last(), Some(&(l, true)));
    c.tick_all(100);
    assert_eq!(c.cas_log.len(), writes + 1);
    assert_eq!(c.raft(l).role(), Role::Leader);
    // Its voice counts: it can be elected again.
    c.raft_mut(l).transfer_leader(s).unwrap();
    c.tick_all(5);
    assert_eq!(c.leader(), Some(s));
}

#[test]
fn what_that_recovery_sent_arrives_too_late_to_bind_the_voter_again() {
    let (mut c, l, s) = bound(51, 1);
    let late = adopt(&c, s, 1);
    c.tick_all(20);
    propose(&mut c, l);
    let last = c.raft(s).last_index();
    assert_eq!(last, c.raft(l).last_index());
    let again = |c: &mut Cluster| {
        for m in [msg(RECOVERER, s, Body::Promise { epoch: 1 }), late.clone()] {
            deliver(c, m);
        }
        assert_eq!(c.raft(s).last_index(), last, "an entry that was committed");
    };
    again(&mut c);
    c.crash(s);
    c.restart(s);
    again(&mut c);
    propose(&mut c, l);
    assert_eq!(c.raft(s).last_index(), last + 1, "it follows");
    // A later recovery may have it.
    deliver(&mut c, msg(RECOVERER, s, Body::Promise { epoch: 2 }));
    propose(&mut c, l);
    assert_eq!(c.raft(s).last_index(), last + 1);
}

#[test]
fn a_release_of_an_earlier_recovery_frees_nobody() {
    let (mut c, l, s) = bound(52, 3);
    let term = c.raft(l).term();
    for (epoch, through, free) in [(0, 2, false), (1, 3, false), (0, 3, true)] {
        let mut m = msg(l, s, Body::Release { through });
        (m.epoch, m.term) = (epoch, term);
        c.raft_mut(s).step(m);
        // A heartbeat of the leader.
        let mut beat = msg(
            l,
            s,
            Body::Append {
                prev_index: 0,
                prev_term: 0,
                entries: Vec::new().into(),
                commit: 0,
                ctx: 1,
            },
        );
        beat.term = term;
        c.raft_mut(s).step(beat);
        let rd = c.raft_mut(s).ready();
        let refused = |m: &Message| m.body == Body::Refused { epoch: 3 };
        assert_eq!(rd.messages.iter().any(refused), !free, "{epoch} {through}");
    }
}

#[test]
fn a_leader_whose_write_fails_goes_on_and_tries_again_later() {
    let (mut c, l, s) = bound(53, 1);
    // The store takes no writes for a while: that must not stop a group that works.
    c.refuse_cas = usize::MAX;
    let (before, term) = (c.raft(s).last_index(), c.raft(l).term());
    let writes = c.cas_log.len();
    for _ in 0..40 {
        c.tick_all(20);
        propose(&mut c, l);
        assert_eq!((c.raft(l).role(), c.raft(l).term()), (Role::Leader, term));
        assert_eq!(c.raft(l).commit(), c.raft(l).last_index());
    }
    let election = (c.cfg)(l).election_ticks as usize;
    let tried = c.cas_log.len() - writes;
    assert!((2..=800 / election + 1).contains(&tried), "{tried} writes");
    assert_eq!(c.raft(s).last_index(), before, "nobody is freed");
    c.refuse_cas = 0;
    c.tick_all(election + 20);
    propose(&mut c, l);
    assert_eq!(c.raft(s).last_index(), c.raft(l).last_index());
    assert_eq!(c.raft(l).term(), term);
}
