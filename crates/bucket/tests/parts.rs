//! Frozen parts against a flat model (AC-121, AC-122): a freeze moves exactly the commits before
//! it, reads over the parts equal reads of one list, and a part is taken only when covered,
//! oldest first, with no snapshot below its newest commit.

use std::ops::Bound::{self, Excluded, Included, Unbounded};

use proptest::prelude::*;
use pscale_bucket::{ApplyError, Parts};
use pscale_clock::Timestamp;

/// `(key, ts, value)`, in log order.
type Model = Vec<(u8, u64, Option<u8>)>;

#[derive(Clone, Debug)]
enum Op {
    Commit(Vec<(u8, Option<u8>)>),
    Freeze,
}

fn ops() -> impl Strategy<Value = Vec<Op>> {
    let write = (0u8..8, proptest::option::weighted(0.7, any::<u8>()));
    proptest::collection::vec(
        prop_oneof![
            4 => proptest::collection::vec(write, 1..4).prop_map(Op::Commit),
            1 => Just(Op::Freeze),
        ],
        0..40,
    )
}

fn ts(t: u64) -> Timestamp {
    Timestamp::from_u64(t)
}

/// Applies `ops` at log indexes 1, 2, ...; the model also says after which index each commit came.
fn build(ops: &[Op]) -> (Parts, Model) {
    let (mut parts, mut model) = (Parts::new(), Model::new());
    for (i, op) in ops.iter().enumerate() {
        let index = i as u64 + 1;
        match op {
            Op::Commit(writes) => {
                for (k, v) in writes {
                    if model.iter().any(|&(mk, t, _)| mk == *k && t == index) {
                        continue;
                    }
                    parts
                        .apply(&[*k], ts(index), v.as_ref().map(std::slice::from_ref))
                        .unwrap();
                    model.push((*k, index, *v));
                }
            }
            Op::Freeze => parts.freeze(index),
        }
    }
    (parts, model)
}

fn at(model: &Model, key: u8, s: u64) -> Option<(u64, Option<u8>)> {
    let seen = model.iter().filter(|(k, t, _)| *k == key && *t <= s);
    seen.max_by_key(|v| v.1).map(|&(_, t, v)| (t, v))
}

fn as_ref(b: &Bound<u8>) -> Bound<&[u8]> {
    match b {
        Included(k) => Included(std::slice::from_ref(k)),
        Excluded(k) => Excluded(std::slice::from_ref(k)),
        Unbounded => Unbounded,
    }
}

fn bound() -> impl Strategy<Value = Bound<u8>> {
    prop_oneof![
        (0u8..9).prop_map(Included),
        (0u8..9).prop_map(Excluded),
        Just(Unbounded)
    ]
}

fn inside(k: u8, lo: &Bound<u8>, hi: &Bound<u8>) -> bool {
    (match lo {
        Included(s) => k >= *s,
        Excluded(s) => k > *s,
        Unbounded => true,
    }) && match hi {
        Included(e) => k <= *e,
        Excluded(e) => k < *e,
        Unbounded => true,
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn reads_over_parts_equal_the_model(
        ops in ops(), s in 0u64..42, lo in bound(), hi in bound(),
    ) {
        let (parts, model) = build(&ops);
        for k in 0..8u8 {
            let got = parts.get(&[k], ts(s)).map(|v| (v.ts.as_u64(), v.value.map(|b| b[0])));
            prop_assert_eq!(got, at(&model, k, s));
            let latest = parts.latest(&[k]).map(|v| (v.ts.as_u64(), v.value.map(|b| b[0])));
            prop_assert_eq!(latest, at(&model, k, u64::MAX));
            let after = model.iter().filter(|(mk, t, _)| *mk == k && *t > s).map(|v| v.1).min();
            prop_assert_eq!(parts.first_after(&[k], ts(s)).map(Timestamp::as_u64), after);
        }
        let want: Vec<_> = (0..8u8)
            .filter(|k| inside(*k, &lo, &hi))
            .filter_map(|k| Some((k, at(&model, k, s), at(&model, k, u64::MAX)?.0)))
            .collect();
        let got: Vec<_> = parts
            .scan_versions(as_ref(&lo), as_ref(&hi), ts(s))
            .map(|e| {
                let v = e.visible.map(|v| (v.ts.as_u64(), v.value.map(|b| b[0])));
                (e.key[0], v, e.newest.as_u64())
            })
            .collect();
        prop_assert_eq!(got, want);
        let live: Vec<_> = (0..8u8)
            .filter(|k| inside(*k, &lo, &hi))
            .filter_map(|k| Some((k, at(&model, k, s)?.1?)))
            .collect();
        let scanned: Vec<_> = parts
            .scan(as_ref(&lo), as_ref(&hi), ts(s))
            .map(|(k, v)| (k[0], v[0]))
            .collect();
        prop_assert_eq!(scanned, live);
    }

    /// AC-121: a freeze at index i holds the commits of the entries between it and the freeze
    /// before, in the SST's order; the active part holds those after the last.
    #[test]
    fn a_freeze_cuts_at_its_index(ops in ops()) {
        let (parts, model) = build(&ops);
        let list = |lo: u64, hi: u64| {
            let mut v: Vec<_> = model.iter().filter(|(_, t, _)| lo < *t && *t < hi).copied().collect();
            v.sort_by_key(|&(k, t, _)| (k, std::cmp::Reverse(t)));
            v
        };
        let held = |t: &pscale_bucket::Memtable| -> Model {
            t.iter().map(|(k, v)| (k[0], v.ts.as_u64(), v.value.map(|b| b[0]))).collect()
        };
        let mut from = 0;
        let mut bytes = parts.active().bytes();
        for f in parts.frozen() {
            prop_assert_eq!(held(f.table()), list(from, f.index()));
            prop_assert!(f.table().versions() > 0);
            from = f.index();
            bytes += f.table().bytes();
        }
        prop_assert_eq!(held(parts.active()), list(from, u64::MAX));
        prop_assert_eq!(parts.bytes(), bytes);
    }

    /// AC-122: only covered parts go, oldest first, none with a commit above an open snapshot.
    #[test]
    fn only_covered_and_unseen_parts_go(
        ops in ops(), through in 0u64..42, pinned in proptest::option::of(0u64..42),
    ) {
        let (mut parts, _) = build(&ops);
        let before: Vec<(u64, u64)> = parts
            .frozen()
            .iter()
            .map(|f| (f.index(), f.table().newest().as_u64()))
            .collect();
        let gone = parts.take_covered(through, pinned.map(ts));
        let want = before
            .iter()
            .take_while(|(i, newest)| *i <= through && pinned.is_none_or(|p| *newest <= p))
            .count();
        prop_assert_eq!(gone.len(), want);
        prop_assert_eq!(gone.iter().map(|f| f.index()).collect::<Vec<_>>(),
            before[..want].iter().map(|b| b.0).collect::<Vec<_>>());
        prop_assert_eq!(parts.frozen().len(), before.len() - want);
        let left: usize = parts.frozen().iter().map(|f| f.table().bytes()).sum();
        prop_assert_eq!(parts.bytes(), parts.active().bytes() + left);
        let left: usize = parts.frozen().iter().map(|f| f.table().versions()).sum();
        prop_assert_eq!(parts.versions(), parts.active().versions() + left);
    }
}

#[test]
fn a_commit_below_the_cut_is_refused_even_after_its_part_is_gone() {
    let mut p = Parts::new();
    p.apply(b"c", ts(3), Some(b"0")).unwrap();
    p.apply(b"a", ts(5), Some(b"1")).unwrap();
    p.freeze(2);
    let frozen = |t| {
        Err(ApplyError::Frozen {
            ts: ts(t),
            cut: ts(5),
        })
    };
    // The version itself again: a replay takes it as a repeat, since newest equals it.
    let (t, newest) = (ts(5), ts(5));
    assert_eq!(
        p.apply(b"a", t, None),
        Err(ApplyError::OutOfOrder { ts: t, newest })
    );
    assert_eq!(p.apply(b"b", ts(4), None), frozen(4));
    assert_eq!(p.apply(b"b", ts(5), None), frozen(5));
    assert_eq!(p.apply(b"c", ts(4), None), frozen(4));
    assert!(frozen(4).unwrap_err().to_string().contains("cut"));
    assert_eq!(p.take_covered(2, None).len(), 1);
    assert_eq!(p.bytes(), 0);
    assert_eq!(p.apply(b"a", ts(5), None), frozen(5));
    p.apply(b"a", ts(6), Some(b"2")).unwrap();
    // Nothing to fold: a second freeze of an empty part makes none.
    p.freeze(3);
    p.freeze(4);
    assert_eq!(p.frozen().len(), 1);
}
