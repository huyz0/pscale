//! The memtable against a model: a flat list of (key, ts, value) read by
//! brute force. Catches a wrong visibility walk, a lost tombstone and a
//! wrong range bound.

use std::ops::Bound::{self, Excluded, Included, Unbounded};

use proptest::prelude::*;
use pscale_bucket::Memtable;
use pscale_clock::Timestamp;

type Model = Vec<(u8, u64, Option<u8>)>;

fn model_get(model: &Model, key: u8, at: u64) -> Option<Option<u8>> {
    model
        .iter()
        .filter(|(k, t, _)| *k == key && *t <= at)
        .max_by_key(|(_, t, _)| *t)
        .map(|(_, _, v)| *v)
}

fn build(ops: &[(u8, u64, Option<u8>)]) -> (Memtable, Model) {
    let mut m = Memtable::new();
    let mut model = Model::new();
    for &(k, t, v) in ops {
        let newest = model
            .iter()
            .filter(|(mk, _, _)| *mk == k)
            .map(|(_, t, _)| *t)
            .max();
        let ok = m
            .apply(
                &[k],
                Timestamp::from_u64(t),
                v.as_ref().map(std::slice::from_ref),
            )
            .is_ok();
        assert_eq!(ok, newest.is_none_or(|n| t > n));
        if ok {
            model.push((k, t, v));
        }
    }
    (m, model)
}

fn bound() -> impl Strategy<Value = Bound<u8>> {
    prop_oneof![
        (0u8..9).prop_map(Included),
        (0u8..9).prop_map(Excluded),
        Just(Unbounded)
    ]
}

fn as_ref(b: &Bound<u8>) -> Bound<&[u8]> {
    match b {
        Included(k) => Included(std::slice::from_ref(k)),
        Excluded(k) => Excluded(std::slice::from_ref(k)),
        Unbounded => Unbounded,
    }
}

fn in_bounds(k: u8, lo: &Bound<u8>, hi: &Bound<u8>) -> bool {
    let above = match lo {
        Included(s) => k >= *s,
        Excluded(s) => k > *s,
        Unbounded => true,
    };
    let below = match hi {
        Included(e) => k <= *e,
        Excluded(e) => k < *e,
        Unbounded => true,
    };
    above && below
}

fn ops() -> impl Strategy<Value = Vec<(u8, u64, Option<u8>)>> {
    proptest::collection::vec((0u8..8, 1u64..50, proptest::option::of(any::<u8>())), 0..60)
}

proptest! {
    #[test]
    fn point_reads_match_the_model(ops in ops(), at in 0u64..60) {
        let (m, model) = build(&ops);
        for key in 0u8..8 {
            let got = m.get(&[key], Timestamp::from_u64(at)).map(|v| v.value.map(|b| b[0]));
            prop_assert_eq!(got, model_get(&model, key, at));
        }
    }

    #[test]
    fn scans_match_the_model(ops in ops(), at in 0u64..60, lo in 0u8..8, hi in 0u8..9) {
        let (m, model) = build(&ops);
        let got: Vec<(u8, u8)> = m
            .scan(Included(&[lo][..]), Excluded(&[hi][..]), Timestamp::from_u64(at))
            .map(|(k, v)| (k[0], v[0]))
            .collect();
        let want: Vec<(u8, u8)> = (lo..hi.max(lo))
            .filter_map(|k| model_get(&model, k, at).flatten().map(|v| (k, v)))
            .collect();
        prop_assert_eq!(got, want);
    }

    #[test]
    fn version_scans_match_the_model(ops in ops(), at in 0u64..60, lo in bound(), hi in bound()) {
        let (m, model) = build(&ops);
        let got: Vec<(u8, Option<Option<u8>>, u64)> = m
            .scan_versions(as_ref(&lo), as_ref(&hi), Timestamp::from_u64(at))
            .map(|e| (e.key[0], e.visible.map(|v| v.value.map(|b| b[0])), e.newest.as_u64()))
            .collect();
        let want: Vec<(u8, Option<Option<u8>>, u64)> = (0u8..8)
            .filter(|k| in_bounds(*k, &lo, &hi))
            .filter_map(|k| {
                let newest = model.iter().filter(|(mk, _, _)| *mk == k).map(|(_, t, _)| *t).max()?;
                Some((k, model_get(&model, k, at), newest))
            })
            .collect();
        prop_assert_eq!(got, want);
    }

}
