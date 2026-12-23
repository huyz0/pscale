//! The voter's side of recovery at its edges: stale and repeated promises, rebinding before an
//! adoption, the adopt message's range, installs and refusals of other epochs, and
//! recoverer-bound messages a voter must ignore.

mod common;

use bytes::Bytes;
use common::{Cluster, Faults};
use pscale_raft::{Body, Message, Ready};

fn msg(from: u64, to: u64, term: u64, body: Body) -> Message {
    Message {
        from,
        to,
        term,
        epoch: 0,
        body,
    }
}

/// A three-voter group without check-quorum, two entries committed; returns it and a follower.
fn group(seed: u64) -> (Cluster, u64) {
    let mut c = Cluster::with_cfg(3, seed, Faults::none(), common::no_check_quorum);
    let l = c.elect();
    for _ in 0..2 {
        c.raft_mut(l).propose(Bytes::from_static(b"a")).unwrap();
    }
    c.quiesce();
    let s = (1..=3).find(|&n| n != l).unwrap();
    (c, s)
}

fn out(c: &mut Cluster, s: u64) -> Ready {
    c.raft_mut(s).ready()
}

fn reported_to(rd: &Ready, to: u64) -> bool {
    rd.persisted_messages
        .iter()
        .chain(&rd.messages)
        .any(|m| m.to == to && matches!(m.body, Body::Report { .. }))
}

#[test]
fn an_older_promise_is_ignored_and_a_same_epoch_one_rebinds_before_adoption() {
    let (mut c, s) = group(40);
    c.raft_mut(s)
        .step(msg(100, s, 0, Body::Promise { epoch: 3 }));
    assert!(reported_to(&out(&mut c, s), 100));
    // Epoch 2 is older than the promise: silence.
    c.raft_mut(s)
        .step(msg(101, s, 0, Body::Promise { epoch: 2 }));
    assert!(!reported_to(&out(&mut c, s), 101));
    assert_eq!(c.raft(s).promised(), 3);
    // Epoch 3 from another recoverer before any adoption: rebinds and reports.
    c.raft_mut(s)
        .step(msg(102, s, 0, Body::Promise { epoch: 3 }));
    assert!(reported_to(&out(&mut c, s), 102));
    // The first recoverer's adoption is now refused: told, not left waiting.
    let last = c.raft(s).last_index();
    let lt = c.raft(s).term_at(last).unwrap();
    c.raft_mut(s).step(msg(
        100,
        s,
        0,
        Body::AdoptFrom {
            epoch: 3,
            last_term: lt,
            last_index: last,
            targets: vec![(s, last)],
            recoverer: 100,
        },
    ));
    let rd = out(&mut c, s);
    assert!(
        rd.messages
            .iter()
            .any(|m| m.to == 100 && matches!(m.body, Body::AdoptFailed { epoch: 3 }))
    );
    // The same recoverer promising again is answered again.
    c.raft_mut(s)
        .step(msg(102, s, 0, Body::Promise { epoch: 3 }));
    assert!(reported_to(&out(&mut c, s), 102));
}

#[test]
fn the_chosen_holder_sends_each_target_exactly_what_follows_its_commit() {
    let (mut c, s) = group(41);
    c.raft_mut(s)
        .step(msg(100, s, 0, Body::Promise { epoch: 1 }));
    c.quiesce();
    let last = c.raft(s).last_index();
    let lt = c.raft(s).term_at(last).unwrap();
    assert!(last >= 3);
    c.raft_mut(s).step(msg(
        100,
        s,
        0,
        Body::AdoptFrom {
            epoch: 1,
            last_term: lt,
            last_index: last,
            targets: vec![(7, 1), (8, last + 5)],
            recoverer: 100,
        },
    ));
    let rd = out(&mut c, s);
    let adopt = |to: u64| {
        rd.messages
            .iter()
            .find_map(|m| match &m.body {
                Body::Adopt {
                    prev_index,
                    entries,
                    ..
                } if m.to == to => Some((
                    *prev_index,
                    entries.iter().map(|e| e.index).collect::<Vec<_>>(),
                )),
                _ => None,
            })
            .expect("an adopt")
    };
    assert_eq!(adopt(7), (1, (2..=last).collect::<Vec<_>>()));
    assert_eq!(adopt(8), (last, Vec::new()), "a target ahead gets the end");
}

#[test]
fn installs_and_refusals_of_other_epochs_are_silent() {
    let (mut c, s) = group(42);
    // An install of epoch 0, the one this voter is in: nothing to acknowledge.
    c.raft_mut(s).step(msg(
        100,
        s,
        0,
        Body::Install {
            epoch: 0,
            voters: vec![s],
            leader: s,
            term: 9,
        },
    ));
    let rd = out(&mut c, s);
    assert!(rd.persisted_messages.is_empty() && rd.messages.is_empty());
    // Promised epoch 2: an adoption request of epoch 1 or of epoch 0 gets no answer.
    c.raft_mut(s)
        .step(msg(100, s, 0, Body::Promise { epoch: 2 }));
    c.quiesce();
    for epoch in [0, 1] {
        c.raft_mut(s).step(msg(
            101,
            s,
            0,
            Body::AdoptFrom {
                epoch,
                last_term: 1,
                last_index: 1,
                targets: vec![(s, 1)],
                recoverer: 101,
            },
        ));
        let rd = out(&mut c, s);
        assert!(rd.messages.is_empty(), "epoch {epoch}");
    }
    // Installed at 2, a late adoption request of epoch 2 from a stranger is silent too.
    c.raft_mut(s).step(msg(
        100,
        s,
        0,
        Body::Install {
            epoch: 2,
            voters: vec![s],
            leader: s,
            term: 9,
        },
    ));
    c.quiesce();
    c.raft_mut(s).step(msg(
        101,
        s,
        0,
        Body::Adopt {
            epoch: 2,
            prev_index: 0,
            prev_term: 0,
            entries: Vec::new(),
            last_index: 0,
            recoverer: 101,
            base: None,
        },
    ));
    assert!(out(&mut c, s).messages.is_empty());
}

#[test]
fn a_recoverer_bound_message_never_moves_a_voters_term() {
    let (mut c, s) = group(43);
    let term = c.raft(s).term();
    for body in [
        Body::Report {
            epoch: 1,
            last_term: 1,
            last_index: 1,
            commit: 1,
        },
        Body::Adopted {
            epoch: 1,
            last_index: 1,
        },
        Body::AdoptFailed { epoch: 1 },
        Body::Installed { epoch: 1 },
    ] {
        c.raft_mut(s).step(msg(9, s, term + 50, body));
        assert_eq!(c.raft(s).term(), term);
        assert!(!c.raft(s).has_ready());
    }
}

#[test]
fn a_recoverer_adopts_only_in_the_epoch_it_was_promised() {
    let (mut c, s) = group(44);
    c.raft_mut(s)
        .step(msg(100, s, 0, Body::Promise { epoch: 2 }));
    c.quiesce();
    let last = c.raft(s).last_index();
    let lt = c.raft(s).term_at(last).unwrap();
    // The same recoverer, a later epoch it was never promised.
    c.raft_mut(s).step(msg(
        100,
        s,
        0,
        Body::AdoptFrom {
            epoch: 3,
            last_term: lt,
            last_index: last,
            targets: vec![(s, last)],
            recoverer: 100,
        },
    ));
    let rd = out(&mut c, s);
    assert!(
        !rd.persisted_messages
            .iter()
            .any(|m| matches!(m.body, Body::Adopted { .. })),
        "adopted for an epoch it never promised"
    );
}
