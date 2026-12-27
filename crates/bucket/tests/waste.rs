//! What reads count for the merge that would have saved them (AC-608).

mod common;

use common::*;
use pscale_bucket::{LOOK, View, Waste};
use pscale_sst::KeyRange;
use std::sync::Arc;

/// Looks in files beyond the first are counted for the merge that would save them, whether what finds the rows
/// is at hand or not.
#[test]
fn looks_in_more_than_one_file_are_counted() {
    let mut w = World::new(4096);
    let rows = |t: u64, odd: u32| -> Vec<Row> {
        (0..100)
            .map(|i| (key(1, 1, 2 * i + odd), t, Some(vec![7; 100])))
            .collect()
    };
    w.file(1, &rows(1, 0), &KeyRange::all());
    // The filters say no, for keys within their range.
    (2..5).for_each(|t| w.file(0, &rows(t, 1), &KeyRange::all()));
    let keys: Vec<_> = (10..27).map(|i| key(1, 1, 2 * i)).collect();
    let keys: Vec<&[u8]> = keys.iter().map(Vec::as_slice).collect();
    let made = |waste: &Arc<Waste>| {
        let view = View::new(Arc::new(w.manifest.clone()), &w.cache(), w.keys.clone());
        view.counted_in(waste.clone())
    };
    // Of the 17 one is counted for all.
    let (three, two) = (3 * 17 * LOOK, 2 * 17 * LOOK);
    for warm in [false, true] {
        let (one_by_one, at_once) = (Arc::new(Waste::new(0)), Arc::new(Waste::new(0)));
        let mut v = made(&one_by_one);
        for key in &keys {
            if !warm {
                v = made(&one_by_one);
            }
            assert!(w.run(v.get(key, ts(9))).unwrap().is_some());
        }
        let v = made(&at_once);
        if warm {
            w.run(v.get_many(&keys, ts(9), false)).unwrap();
            at_once.forget();
        }
        assert!(
            w.run(v.get_many(&keys, ts(9), false))
                .unwrap()
                .iter()
                .all(Option::is_some)
        );
        for waste in [one_by_one, at_once] {
            let got = waste.look(0, 9);
            assert_eq!((got.whole, got.new), (three, two), "warm: {warm}");
        }
    }
}
