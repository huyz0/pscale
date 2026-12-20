//! The memtable against a model: a flat list of (key, ts, value) read by
//! brute force. Catches a wrong visibility walk, a wrong range bound and a
//! prune that drops a version a reader at the horizon still sees.

use std::ops::Bound::{Excluded, Included};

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
    fn prune_never_changes_a_read_at_or_after_the_horizon(ops in ops(), horizon in 0u64..60, at in 0u64..60) {
        let (mut m, model) = build(&ops);
        m.prune(Timestamp::from_u64(horizon));
        let at = at.max(horizon);
        for key in 0u8..8 {
            let got = m.get(&[key], Timestamp::from_u64(at)).map(|v| v.value.map(|b| b[0]));
            let want = model_get(&model, key, at);
            // a pruned tombstone reads as absent, which a reader cannot tell apart
            prop_assert_eq!(got.flatten(), want.flatten());
        }
    }
}
