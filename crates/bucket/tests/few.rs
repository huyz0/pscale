//! Short ranges read together ([`View::few`]): requests and rounds, and what hides rows.

mod common;

use common::*;
use proptest::prelude::*;
use pscale_bucket::{Chunk, Cursor, FewRows, View};
use pscale_sst::{KeyRange, RangeTombstone};
use std::sync::Arc;
use std::time::Duration;

fn merged(few: FewRows, view: &View, ranges: &[KeyRange]) -> Vec<(Vec<u8>, Vec<u8>)> {
    let until = ranges.get(few.whole()).map(|r| &r.start[..]);
    let mut got = vec![];
    let row = |k: &[u8], v: &[u8]| got.push((k.to_vec(), v.to_vec()));
    few.merge(Some(view), &Chunk::default(), until, row);
    got
}

/// A run and `l0` newer files, whose index partitions are reads of their own, of `len`-byte rows.
fn large(l0: u64, len: usize) -> World {
    let mut w = World::new(1024);
    w.writer.index_partition = 1024;
    w.writer.filter_keys = 512;
    let mut x = 1u64;
    let mut value = || {
        let mut word = || {
            x = x
                .wrapping_mul(0x5851_F42D_4C95_7F2D)
                .wrapping_add(0x1405_7B7E_F767_814F);
            (x >> 32) as u8
        };
        Some((0..len).map(|_| word()).collect::<Vec<u8>>())
    };
    let mut table =
        |n: u32, t: u64| -> Vec<Row> { (0..n).map(|k| (key(1, 1, k * 2), t, value())).collect() };
    let (run, newer) = (table(6_000, 1), (0..l0).map(|t| table(3_000, 2 + t)));
    w.file(1, &run, &KeyRange::all());
    newer.for_each(|rows| w.file(0, &rows, &KeyRange::all()));
    w
}

/// AC-290: ranges whose blocks are not at hand take the three rounds of one lookup, together, and
/// fewer requests than scans of each.
#[test]
fn many_cold_ranges_take_the_rounds_of_one() {
    for (l0, step) in [(0, 2), (0, 194), (4, 194), (12, 2)] {
        let w = large(l0, 1_000);
        w.latency(10);
        let range = |i: u32| KeyRange::new(&key(1, 1, i * step), &key(1, 1, i * step + 2));
        let ranges: Vec<_> = (0..60).map(range).collect();
        let v = w.view();
        let (mut want, g0) = (vec![], w.gets());
        for r in &ranges {
            want.extend(w.run(rows(&mut Cursor::new(v.clone(), r.clone(), ts(99)), 9)));
        }
        let alone = w.gets() - g0;
        let cache = w.roomy_cache();
        let v = View::new(Arc::new(w.manifest.clone()), &cache, w.keys.clone());
        let (t0, g0) = (elapsed(&w), w.gets());
        let few = w.run(v.few(&ranges, ts(99))).unwrap();
        assert_eq!(few.whole(), 60);
        assert!(merged(few, &v, &ranges) == want && want.len() == 60);
        let (together, took) = (w.gets() - g0, elapsed(&w) - t0);
        let bytes = Duration::from_millis(3 * l0);
        assert!(took <= Duration::from_millis(30) + bytes, "{took:?}");
        // Ranges that go on in the next block or partition read those in the same rounds.
        assert!(together <= 4 * (l0 + 1), "{l0} L0 files: {together}");
        assert!(5 * together <= alone, "{together} requests, {alone} alone");
        // Warm: no request, no wait.
        let (t0, g0) = (elapsed(&w), w.gets());
        assert_eq!(w.run(v.few(&ranges, ts(99))).unwrap().whole(), 60);
        assert_eq!((elapsed(&w), w.gets()), (t0, g0));
    }
}

/// AC-290: a block that is not at hand is read, though the ranges end in one that is.
#[test]
fn a_range_that_begins_in_a_cold_block_is_whole() {
    let w = large(0, 1_000);
    let range = |from, to| KeyRange::new(&key(1, 1, from), &key(1, 1, to));
    // A row fills a block, so the first range begins in the block before those of the others.
    for (from, warm) in [(100, 102), (100, 104), (102, 100)] {
        let v = w.view();
        assert!(w.run(v.get(&key(1, 1, warm), ts(9))).unwrap().is_some());
        let ranges = [range(from, 103), range(103, 104)];
        let few = w.run(v.few(&ranges, ts(9))).unwrap();
        let want: Vec<_> = (from..104).step_by(2).map(|k| key(1, 1, k)).collect();
        let got = merged(few, &v, &ranges).into_iter().map(|(k, _)| k);
        assert!(got.eq(want), "from {from}, {warm} at hand");
    }
}

/// AC-290: a range of many rows is left to a scan, and no answer is much longer than it may be.
#[test]
fn a_long_range_ends_an_answer() {
    let w = large(1, 1_000);
    let v = w.view();
    let range = |from, to| KeyRange::new(&key(1, 1, from), &key(1, 1, to));
    // Three hundred keys are more than are read of a range.
    let ranges = [range(0, 4), range(100, 700), range(1_000, 1_002)];
    let whole = |r: &[KeyRange]| w.run(v.few(r, ts(99))).unwrap().whole();
    assert_eq!(whole(&ranges), 1);
    assert_eq!(whole(&ranges[1..]), 0);
    assert_eq!(whole(&ranges[2..]), 1);
    // The same of short rows, which lie in few blocks: more than 256 are a scan's.
    let mut short = World::new(16 << 10);
    let rows: Vec<Row> = (0..700).map(|k| (key(1, 1, k), 1, Some(vec![7]))).collect();
    short.file(1, &rows, &KeyRange::all());
    let of = |n: u32| short.run(short.view().few(&[range(10, 10 + n)], ts(99)));
    assert_eq!(
        [200, 256, 257, 600].map(|n| of(n).unwrap().whole()),
        [1, 1, 0, 0]
    );
    // Ranges of three rows of a kilobyte: some twenty of them fill an answer of 64 KiB.
    let ranges: Vec<_> = (0..40).map(|i| range(i * 100, i * 100 + 6)).collect();
    let few = w.run(v.few(&ranges, ts(99))).unwrap();
    let n = few.whole();
    assert!((15..=22).contains(&n), "{n}");
    assert_eq!(merged(few, &v, &ranges).len(), n * 3);
}

#[test]
fn ranges_that_are_not_apart_are_refused() {
    let w = large(0, 10);
    let v = w.view();
    let range = |from, to| KeyRange::new(&key(1, 1, from), &key(1, 1, to));
    for ranges in [
        [range(4, 8), range(0, 2)],
        [range(0, 4), range(2, 6)],
        [KeyRange::all(), range(2, 6)],
    ] {
        assert!(w.run(v.few(&ranges, ts(9))).is_err());
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(300))]

    /// AC-290: range tombstones, drops and clips hide from ranges read together what they hide
    /// from a scan.
    #[test]
    fn ranges_together_are_what_scans_give(
        h in history(), split in 0u64..40, t in 1u64..45, s in 0u64..45, db in 1u64..4,
        lo in 0u32..6, hi in 0u32..7, how in 0..3, block in block(), wide in 1u32..4,
    ) {
        let some = KeyRange::new(&key(db, 1, lo), &key(db, 1, hi));
        let mut w = World::new(block);
        let part = |keep: &dyn Fn(u64) -> bool| -> Vec<Row> {
            h.iter().filter(|r| keep(r.1)).cloned().collect()
        };
        let clip = if how == 2 && !some.is_empty() { some.clone() } else { KeyRange::all() };
        w.file(1, &part(&|c| c <= split), &clip);
        let mut tombs = vec![];
        match how {
            0 => w.manifest.set.add_drop(&some, t, &*w.keys).unwrap(),
            1 if !some.is_empty() => tombs.push(RangeTombstone {
                start: some.start.clone(),
                end: some.end.clone().unwrap(),
                ts: t,
            }),
            _ => {}
        }
        w.file_with(0, &part(&|c| c > split), &tombs, &KeyRange::all());
        w.manifest.folded_through = 100;
        let v = w.view();
        let ranges: Vec<_> = (0..12).step_by(wide as usize + 1)
            .map(|k| KeyRange::new(&key(db, 1, k), &key(db, 1, k + wide))).collect();
        let few = w.run(v.few(&ranges, ts(s))).unwrap();
        let whole = few.whole();
        // A tombstone in a file leaves a range to a scan, and versions in many blocks do.
        prop_assert!(whole == ranges.len() || !tombs.is_empty() || block < 4096);
        let mut want = vec![];
        for r in &ranges[..whole] {
            want.extend(w.run(rows(&mut Cursor::new(Arc::clone(&v), r.clone(), ts(s)), 1000)));
        }
        prop_assert_eq!(merged(few, &v, &ranges), want);
    }
}
