//! What reads count for the merge that would have saved them (AC-608).

mod common;

use common::*;
use pscale_bucket::{At, Cursor, LOOK, View, Waste};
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
    // A scan looks once in each.
    let waste = Arc::new(Waste::new(0));
    let mut c = Cursor::new(Arc::new(made(&waste)), KeyRange::all(), ts(9));
    loop {
        match c.advance().unwrap() {
            At::Row => {}
            At::Fill => w.run(c.fill()).unwrap(),
            _ => break,
        }
    }
    drop(c);
    let got = waste.look(0, 9);
    assert_eq!((got.whole, got.new), (3 * LOOK, 2 * LOOK));
}

/// Of a batch some keys wait for a newer file and the others for none: the oldest file is asked for these first, and for
/// those later. That is one look for each.
#[test]
fn a_batch_that_is_cold_in_part_is_counted_once() {
    let mut w = World::new(4096);
    let rows = |from: u32, to: u32, t: u64| -> Vec<Row> {
        let row = |i| (key(1, 1, i), t, Some(vec![7; 100]));
        (from..to).map(row).collect()
    };
    w.file(1, &rows(0, 100, 1), &KeyRange::all());
    // Only the last two keys may be in the others, and the newest one's filter says no.
    let newer = KeyRange {
        start: key(1, 1, 100),
        end: Some(key(1, 1, 200)),
    };
    w.file(0, &rows(100, 200, 2), &newer);
    let odd = (90..98).map(|i| (key(1, 1, 2 * i + 1), 3, Some(vec![7; 100])));
    w.file(0, &odd.collect::<Vec<_>>(), &newer);
    let cache = w.cache();
    let view = |waste: &Arc<Waste>| {
        let view = View::new(Arc::new(w.manifest.clone()), &cache, w.keys.clone());
        view.counted_in(waste.clone())
    };
    let keys: Vec<_> = (0..15).chain([182, 184]).map(|i| key(1, 1, i)).collect();
    let keys: Vec<&[u8]> = keys.iter().map(Vec::as_slice).collect();
    let warm = Arc::new(Waste::new(0));
    // The oldest is at hand, the others are not.
    w.run(view(&warm).get_many(&keys[..15], ts(9), false))
        .unwrap();
    for turn in ["in part", "warm"] {
        let waste = Arc::new(Waste::new(0));
        let got = w.run(view(&waste).get_many(&keys, ts(9), false)).unwrap();
        assert!(got.iter().all(Option::is_some));
        // Two in each new one, and in the oldest all or, once the others are at hand, those that they don't have.
        assert_eq!(waste.look(0, 9).whole, 4 * LOOK, "{turn}");
    }
}
