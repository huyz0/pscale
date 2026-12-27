//! Frozen parts against a flat model (AC-121, AC-122): a freeze moves exactly the commits before
//! it, reads over the parts equal reads of one list, and a part is taken only when covered,
//! oldest first, with no snapshot below its newest commit.

use std::ops::Bound::{self, Excluded, Included, Unbounded};
use std::ops::ControlFlow;
use std::sync::Arc;

use proptest::prelude::*;
use pscale_bucket::{Added, ApplyError, KEYS_PER_MARK, Marks, Parts, SheetWriter};
use pscale_clock::Timestamp;

/// `(key, ts, value, log index)`, in log order.
type Model = Vec<(u8, u64, Option<u8>, u64)>;

#[derive(Clone, Debug)]
enum Op {
    /// Writes, and how far below its log index the timestamp is: a transaction prepared long ago.
    Commit(Vec<(u8, Option<u8>)>, u64),
    Freeze,
    Watch,
}

fn ops() -> impl Strategy<Value = Vec<Op>> {
    let write = (0u8..8, proptest::option::weighted(0.7, any::<u8>()));
    proptest::collection::vec(
        prop_oneof![
            4 => (proptest::collection::vec(write, 1..4), prop_oneof![Just(0), 0u64..40])
                .prop_map(|(w, back)| Op::Commit(w, back)),
            1 => Just(Op::Freeze),
            1 => Just(Op::Watch),
        ],
        0..40,
    )
}

fn ts(t: u64) -> Timestamp {
    Timestamp::from_u64(t)
}

/// Applies `ops` at log indexes 1, 2, ... A commit's timestamp is above its keys' newest, as their
/// locks see to, and otherwise anywhere up to its index.
fn build(ops: &[Op]) -> (Parts, Model) {
    let (mut parts, mut model) = (Parts::new(), Model::new());
    for (i, op) in ops.iter().enumerate() {
        let index = i as u64 + 1;
        match op {
            Op::Commit(writes, back) => {
                for (k, v) in writes {
                    let newest = model.iter().filter(|m| m.0 == *k).map(|m| m.1).max();
                    let t = index.saturating_sub(*back).max(newest.unwrap_or(0) + 1);
                    if t > index {
                        continue;
                    }
                    parts
                        .apply(&[*k], ts(t), v.as_ref().map(std::slice::from_ref))
                        .unwrap();
                    model.push((*k, t, *v, index));
                }
            }
            Op::Freeze => parts.freeze(index),
            Op::Watch => parts.watch(),
        }
    }
    (parts, model)
}

fn at(model: &Model, key: u8, s: u64) -> Option<(u64, Option<u8>)> {
    let seen = model.iter().filter(|(k, t, ..)| *k == key && *t <= s);
    seen.max_by_key(|v| v.1).map(|&(_, t, v, _)| (t, v))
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
            let after = model.iter().filter(|(mk, t, ..)| *mk == k && *t > s).map(|v| v.1).min();
            prop_assert_eq!(parts.first_after(&[k], ts(s)).map(Timestamp::as_u64), after);
            let gone = model.iter().filter(|(mk, t, v, _)| *mk == k && *t >= s && v.is_none());
            let first = parts.first_delete_from(&[k], ts(s));
            prop_assert_eq!(first.map(Timestamp::as_u64), gone.map(|v| v.1).min());
        }
        // The same keys together, some twice.
        let keys: Vec<[u8; 1]> = (0..8u8).chain([3, 0]).map(|k| [k]).collect();
        let asked: Vec<&[u8]> = keys.iter().map(|k| &k[..]).collect();
        let mut seen = vec![None; asked.len()];
        parts.get_many(&asked, ts(s), &mut seen);
        let alone: Vec<_> = asked.iter().map(|k| parts.get(k, ts(s))).collect();
        prop_assert_eq!(seen, alone);
        // `s` as the index of a freeze: a commit is left if none between it and `s` cut it off.
        let cut = |from: u64| (from..=s).any(|i| matches!(ops.get(i as usize - 1), Some(Op::Freeze)));
        let left = model.iter().filter(|(.., i)| !cut(*i)).map(|v| v.1).min();
        prop_assert_eq!(parts.oldest_after(s).map(Timestamp::as_u64), left);
        let newer = model.iter().any(|(k, t, ..)| *t > s && inside(*k, &lo, &hi));
        prop_assert_eq!(parts.changed(as_ref(&lo), as_ref(&hi), ts(s)), newer);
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
        // The same a visit at a time, up to where it is broken off.
        let all: Vec<_> = parts.scan_versions(as_ref(&lo), as_ref(&hi), ts(s)).collect();
        for n in 1..=all.len() + 1 {
            let mut seen = Vec::new();
            let end = parts.scan_versions(as_ref(&lo), as_ref(&hi), ts(s)).visit(|key, value, any| {
                seen.push((key, value, any));
                if seen.len() == n { ControlFlow::Break(()) } else { ControlFlow::Continue(()) }
            });
            prop_assert_eq!(end.is_break(), n <= all.len());
            let want = all.iter().take(n);
            let want = want.map(|e| (e.key, e.visible.and_then(|v| v.value), e.visible.is_some()));
            prop_assert_eq!(seen, want.collect::<Vec<_>>());
        }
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
            let within = model.iter().filter(|m| lo < m.3 && m.3 < hi);
            let mut v: Vec<_> = within.map(|&(k, t, v, _)| (k, t, v)).collect();
            v.sort_by_key(|&(k, t, _)| (k, std::cmp::Reverse(t)));
            v
        };
        let held = |t: &pscale_bucket::Memtable| -> Vec<(u8, u64, Option<u8>)> {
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
fn a_commit_below_the_cut_goes_in_unless_its_key_has_a_newer_version() {
    let mut p = Parts::new();
    p.apply(b"c", ts(3), Some(b"0")).unwrap();
    p.apply(b"a", ts(5), Some(b"1")).unwrap();
    p.freeze(2);
    let below = |t, newest| {
        Err(ApplyError::OutOfOrder {
            ts: ts(t),
            newest: ts(newest),
        })
    };
    // The same version again, and one that would go under a frozen one.
    assert_eq!(p.apply(b"a", ts(5), None), below(5, 5));
    assert_eq!(p.apply(b"a", ts(4), None), below(4, 5));
    assert_eq!(p.apply(b"c", ts(3), None), below(3, 3));
    let list = |k: &[u8]| vec![(k.into(), None)];
    assert_eq!(p.apply_sorted(ts(5), list(b"a")), below(5, 5));
    assert_eq!(p.apply_sorted(ts(3), list(b"c")), below(3, 3));
    // Prepared before the freeze, its outcome logged after.
    p.apply(b"b", ts(4), Some(b"2")).unwrap();
    p.apply(b"c", ts(4), None).unwrap();
    assert_eq!(p.apply(b"c", ts(4), None), below(4, 4));
    let held = |p: &Parts, k: &[u8], t| p.get(k, ts(t)).map(|v| v.ts.as_u64());
    assert_eq!(
        [3, 4, 9].map(|t| held(&p, b"b", t)),
        [None, Some(4), Some(4)]
    );
    assert_eq!(
        [2, 3, 4].map(|t| held(&p, b"c", t)),
        [None, Some(3), Some(4)]
    );
    assert_eq!(p.take_covered(2, None).len(), 1);
    assert_eq!(p.versions(), 2);
    p.apply(b"a", ts(6), Some(b"2")).unwrap();
    p.freeze(3);
    // Nothing to fold: a freeze of an empty part makes none.
    p.freeze(4);
    assert_eq!(p.frozen().len(), 1);
}

/// A walk over the marks that is stopped again and again, with a freeze meanwhile, finds what one
/// that nobody stops does.
#[test]
fn marks_are_found_a_few_at_a_time() {
    let mut parts = Parts::new();
    let marks = [70, 0, 32, 5];
    for (at, n) in marks.iter().enumerate() {
        for i in 0..n * KEYS_PER_MARK as u32 {
            let key = [&i.to_be_bytes()[..], &[at as u8]].concat();
            parts.apply(&key, ts(1), Some(b"v")).unwrap();
        }
        if at < 3 {
            parts.freeze(at as u64 + 1);
        }
    }
    let mut whole = Marks::default();
    assert!(parts.marks(Unbounded, Unbounded, &mut whole, || false));
    assert_eq!(whole.keys.len(), 107);
    let (mut some, mut held) = (Marks::default(), Vec::new());
    while !parts.marks(Unbounded, Unbounded, &mut some, || true) {
        held.push(some.keys.len());
        parts.freeze(9);
    }
    assert_eq!(held, [32, 64, 96]);
    assert_eq!(some.keys, whole.keys);
    // Only those inside the range, wherever it goes on.
    let (lo, hi) = (whole.keys[10].clone(), whole.keys[60].clone());
    let (lo, hi) = (Excluded(&lo[..]), Included(&hi[..]));
    let mut some = Marks::default();
    while !parts.marks(lo, hi, &mut some, || true) {}
    let inside = |k: &&Vec<u8>| **k > whole.keys[10] && **k <= whole.keys[60];
    let want: Vec<_> = whole.keys.iter().filter(inside).cloned().collect();
    assert_eq!(some.keys, want);
}

/// Rows in one piece that are replayed once their part is frozen are refused as any other.
#[test]
fn a_sheet_is_no_newer_than_what_is_frozen() {
    let mut w = SheetWriter::default();
    for k in 0..100 {
        assert_eq!(w.push(&[k], b"v"), Added::Yes);
    }
    let sheet = Arc::new(w.take().unwrap());
    let mut parts = Parts::new();
    parts.apply_sheet(ts(5), &sheet).unwrap();
    parts.freeze(1);
    for t in [4, 5] {
        let refused = ApplyError::OutOfOrder {
            ts: ts(t),
            newest: ts(5),
        };
        assert_eq!(parts.apply_sheet(ts(t), &sheet), Err(refused));
    }
    assert_eq!(parts.versions(), 100);
    parts.apply_sheet(ts(6), &sheet).unwrap();
    assert_eq!(parts.versions(), 200);
}
