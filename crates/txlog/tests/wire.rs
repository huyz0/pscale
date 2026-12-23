//! What one node sends another arrives as it was, and nothing else is taken for it.

use std::sync::Arc;

use bytes::Bytes;
use proptest::collection::{btree_set, vec};
use proptest::option;
use proptest::prelude::*;
use pscale_raft::{Base, Body, Entry, EntryKind, Membership, Message};
use pscale_txlog::wire::{NotABatch, decode, encode};
use pscale_txlog::{Batch, Envelope};

fn membership() -> impl Strategy<Value = Membership> {
    let set = || btree_set(any::<u64>(), 0..4);
    (set(), set(), set()).prop_map(|(voters, outgoing, learners)| Membership {
        voters,
        outgoing,
        learners,
    })
}

/// Entries after `prev`.
fn entries(prev: u64) -> impl Strategy<Value = Vec<Entry>> {
    let kind = prop_oneof![
        vec(any::<u8>(), 0..40).prop_map(|d| (EntryKind::Normal, Bytes::from(d))),
        Just((EntryKind::Noop, Bytes::new())),
        membership().prop_map(|m| (EntryKind::Config(m), Bytes::new())),
    ];
    vec((any::<u64>(), kind), 0..5).prop_map(move |all| {
        let entry = |(i, (term, (kind, data)))| Entry {
            term,
            index: prev + 1 + i as u64,
            kind,
            data,
        };
        all.into_iter().enumerate().map(entry).collect()
    })
}

fn base() -> impl Strategy<Value = Base> {
    let n = any::<u64>;
    let voted = membership().prop_filter("a voter", |m| !m.voters.is_empty());
    (0..u64::MAX, n(), voted, n()).prop_map(|(index, term, membership, conf_index)| Base {
        index,
        term,
        membership,
        conf_index,
    })
}

fn body() -> impl Strategy<Value = Body> {
    let n = any::<u64>;
    let b = any::<bool>;
    let prev = prop_oneof![0..u64::MAX - 10, Just(u64::MAX - 5)];
    let asks = prop_oneof![
        (n(), n()).prop_map(|(last_term, last_index)| Body::PreVote {
            last_term,
            last_index
        }),
        b().prop_map(|granted| Body::PreVoteResp { granted }),
        (n(), n(), b()).prop_map(|(last_term, last_index, transfer)| Body::Vote {
            last_term,
            last_index,
            transfer
        }),
        b().prop_map(|granted| Body::VoteResp { granted }),
        (
            prev.clone().prop_flat_map(|p| (Just(p), entries(p))),
            n(),
            n(),
            n()
        )
            .prop_map(|((prev_index, e), prev_term, commit, ctx)| Body::Append {
                prev_index,
                prev_term,
                entries: Arc::from(e),
                commit,
                ctx
            }),
        (b(), n(), n()).prop_map(|(reject, index, ctx)| Body::AppendResp { reject, index, ctx }),
        Just(Body::TimeoutNow),
    ];
    let recovers = prop_oneof![
        n().prop_map(|epoch| Body::Promise { epoch }),
        (n(), n(), n(), n()).prop_map(|(epoch, last_term, last_index, commit)| Body::Report {
            epoch,
            last_term,
            last_index,
            commit
        }),
        (n(), n(), n(), vec((n(), n()), 0..4), n()).prop_map(
            |(epoch, last_term, last_index, targets, recoverer)| Body::AdoptFrom {
                epoch,
                last_term,
                last_index,
                targets,
                recoverer
            }
        ),
        (
            n(),
            prev.prop_flat_map(|p| (Just(p), entries(p))),
            n(),
            n(),
            n(),
            option::of(base())
        )
            .prop_map(
                |(epoch, (prev_index, entries), prev_term, last_index, recoverer, base)| {
                    Body::Adopt {
                        epoch,
                        prev_index,
                        prev_term,
                        entries,
                        last_index,
                        recoverer,
                        base,
                    }
                }
            ),
        (n(), n()).prop_map(|(epoch, last_index)| Body::Adopted { epoch, last_index }),
        n().prop_map(|epoch| Body::AdoptFailed { epoch }),
        (n(), vec(n(), 0..4), n(), n()).prop_map(|(epoch, voters, leader, term)| Body::Install {
            epoch,
            voters,
            leader,
            term
        }),
        n().prop_map(|epoch| Body::Installed { epoch }),
        n().prop_map(|epoch| Body::Ask { epoch }),
        n().prop_map(|epoch| Body::Refused { epoch }),
        n().prop_map(|through| Body::Release { through }),
        base().prop_map(|b| Body::Admit {
            membership: b.membership,
            conf_index: b.conf_index
        }),
        (base(), n()).prop_map(|(base, ctx)| Body::Reset { base, ctx }),
        n().prop_map(|epoch| Body::Willing { epoch }),
    ];
    prop_oneof![asks, recovers]
}

fn batch() -> impl Strategy<Value = Batch> {
    let one = (any::<u64>(), any::<u64>(), any::<u64>(), body());
    let one = one.prop_map(|(group, term, epoch, body)| Envelope {
        group,
        msg: Message {
            from: 3,
            to: 5,
            term,
            epoch,
            body,
        },
    });
    vec(one, 0..6)
}

fn bytes(b: &Batch) -> Vec<u8> {
    let mut out = b"what was here before".to_vec();
    encode(b, &mut out);
    out
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2_000))]

    #[test]
    fn a_batch_arrives_as_it_was(b in batch()) {
        prop_assert_eq!(decode(3, 5, bytes(&b).into()), Ok(b));
    }

    /// Cut short, it is a batch of fewer messages or none.
    #[test]
    fn a_batch_cut_short_is_no_other(b in batch(), at in any::<prop::sample::Index>()) {
        let mut all = bytes(&b);
        all.truncate(at.index(all.len()));
        if let Ok(some) = decode(3, 5, all.into()) {
            prop_assert_eq!(&some[..], &b[..some.len()]);
            prop_assert!(some.len() < b.len());
        }
    }

    /// Whatever arrives is refused, or is what its own sender could have said.
    #[test]
    fn other_bytes_harm_nothing(b in batch(), at in any::<prop::sample::Index>(), to in any::<u8>()) {
        let mut all = bytes(&b);
        let at = at.index(all.len());
        all[at] = to;
        if let Ok(b) = decode(3, 5, all.clone().into()) {
            prop_assert!(b.iter().all(|e| (e.msg.from, e.msg.to) == (3, 5)));
            // A set may come in another order than it is written in, or with one node twice.
            prop_assert!(bytes(&b).len() <= all.len());
        }
    }
}

#[test]
fn a_count_beyond_the_bytes_there_are_is_refused() {
    let head = |kind: u8, fields: usize| {
        let mut b = vec![2];
        b.extend([0; 24]);
        b.push(kind);
        b.extend(vec![0; 8 * fields]);
        b
    };
    // An append, an adoption, its targets and an install: each says that 2^32 - 1 items follow.
    for (kind, fields) in [(4, 2), (10, 3), (9, 3), (13, 1)] {
        let mut b = head(kind, fields);
        b.extend([255; 4]);
        b.extend([0; 64]);
        assert_eq!(decode(3, 5, b.into()), Err(NotABatch), "{kind}");
    }
    // The last index there is, and nothing after it.
    let mut b = head(4, 0);
    b.extend([255; 8]);
    b.extend([0; 28]);
    assert_eq!(decode(3, 5, b.into()).unwrap().len(), 1);
    // Entries whose numbers would run over.
    let mut b = head(4, 0);
    b.extend([255; 8]);
    b.extend([0; 8]);
    b.extend([0, 0, 0, 1]);
    b.extend([0; 8]);
    b.push(1);
    b.extend([0; 16]);
    assert_eq!(decode(3, 5, b.into()), Err(NotABatch));
}

#[test]
fn another_format_is_refused() {
    assert_eq!(decode(3, 5, Bytes::new()), Err(NotABatch));
    assert_eq!(decode(3, 5, Bytes::from_static(&[1])), Err(NotABatch));
    assert_eq!(decode(3, 5, Bytes::from_static(&[2])), Ok(Batch::new()));
    assert!(NotABatch.to_string().contains("known format"));
}

/// The entries of a large append are not copied out of what arrived.
#[test]
fn entries_share_the_bytes_they_came_in() {
    let e = Entry {
        term: 1,
        index: 8,
        kind: EntryKind::Normal,
        data: Bytes::from(vec![7; 10_000]),
    };
    let body = Body::Append {
        prev_index: 7,
        prev_term: 1,
        entries: Arc::from([e]),
        commit: 7,
        ctx: 0,
    };
    let msg = Message {
        from: 3,
        to: 5,
        term: 1,
        epoch: 0,
        body,
    };
    let sent = Bytes::from(bytes(&vec![Envelope { group: 1, msg }]));
    let got = decode(3, 5, sent.clone()).unwrap();
    let Body::Append { entries, .. } = &got[0].msg.body else {
        panic!("not an append");
    };
    assert!(sent.as_ptr_range().contains(&entries[0].data.as_ptr()));
}

/// A log cannot begin at the last index there is, nor in a group without voters or with too many.
#[test]
fn a_base_no_log_can_begin_at_is_refused() {
    let read = |body| {
        let msg = Message {
            from: 3,
            to: 5,
            term: 1,
            epoch: 0,
            body,
        };
        let mut b = Vec::new();
        encode(&vec![Envelope { group: 1, msg }], &mut b);
        decode(3, 5, b.into()).is_ok()
    };
    let reset = |index, voters: u64, outgoing: u64| {
        let base = Base {
            index,
            term: 1,
            membership: Membership {
                outgoing: (0..outgoing).collect(),
                ..Membership::new(0..voters)
            },
            conf_index: 0,
        };
        // The same membership is refused where a voter is told what it is of.
        let admit = Body::Admit {
            membership: base.membership.clone(),
            conf_index: 0,
        };
        (read(Body::Reset { base, ctx: 0 }), read(admit))
    };
    let (both, neither) = ((true, true), (false, false));
    assert_eq!([reset(u64::MAX - 1, 16, 16), reset(0, 1, 0)], [both; 2]);
    assert_eq!(reset(u64::MAX, 3, 0), (false, true));
    for (voters, outgoing) in [(0, 3), (17, 0), (3, 17)] {
        assert_eq!(reset(7, voters, outgoing), neither);
    }
}
