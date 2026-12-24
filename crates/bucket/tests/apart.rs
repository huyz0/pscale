//! Rows known to be there, and files that have nothing near them (AC-310).

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use pscale_bucket::{Manifest, View};
use pscale_sst::KeyRange;

const FAR: u32 = 100_000;

/// `n` rows of table 1 from `from` on, every other key, at timestamp `t`.
fn rows(from: u32, n: u32, t: u64) -> Vec<Row> {
    let value = |k: u32| {
        (0..250).flat_map(move |i: u32| {
            (k.wrapping_mul(0x9E37_79B9) ^ i.wrapping_mul(0x5BD1_E995)).to_le_bytes()
        })
    };
    (0..n)
        .map(|i| (key(1, 1, from + 2 * i), t, Some(value(from + i).collect())))
        .collect()
}

/// An old file, and a newer one with a row before all of its rows and many behind them.
fn world() -> World {
    let mut w = World::new(1024);
    w.writer.index_partition = 1024;
    w.writer.filter_keys = 512;
    w.file(1, &rows(2, 6_000, 1), &KeyRange::all());
    let newer = [rows(0, 1, 2), rows(FAR, 6_000, 2)].concat();
    w.file(0, &newer, &KeyRange::all());
    w.latency(10);
    w
}

/// What `keys` have, and the requests and the time that takes: `known` or not to have rows, once the
/// rows of `warm` were read.
fn cost(w: &World, keys: &[Vec<u8>], warm: &[Vec<u8>], known: bool) -> (Vec<u64>, u64, Duration) {
    let keys: Vec<&[u8]> = keys.iter().map(Vec::as_slice).collect();
    let cache = w.roomy_cache();
    let view = |m: &Manifest| View::new(Arc::new(m.clone()), &cache, w.keys.clone());
    let v = view(&w.manifest);
    for k in warm {
        assert!(w.run(v.get(k, ts(99))).unwrap().is_some());
    }
    let before = (w.gets(), elapsed(w));
    let got = w.run(v.get_many(&keys, ts(99), known)).unwrap();
    let after = (w.gets(), elapsed(w));
    let got = got.into_iter().map(|f| f.unwrap().ts.as_u64()).collect();
    (got, after.0 - before.0, after.1 - before.1)
}

/// Rows that only the newer file can have, as the older one ends before them: no filter is read for
/// those, though it is not the oldest file.
#[test]
fn rows_behind_an_older_file_need_no_filter() {
    let w = world();
    let keys: Vec<_> = (0..60).map(|i| key(1, 1, FAR + i * 180)).collect();
    let warm = [key(1, 1, 0), key(1, 1, 2)];
    let (asking, knowing) = (cost(&w, &keys, &warm, false), cost(&w, &keys, &warm, true));
    assert_eq!(knowing.0, [2; 60]);
    assert_eq!(knowing.0, asking.0);
    assert_eq!(knowing.1 + 1, asking.1);
    assert!(knowing.2 + Duration::from_millis(10) <= asking.2);
    // Fewer keys are not worth the look.
    let few = &keys[..6];
    assert_eq!(cost(&w, few, &warm, true).1, cost(&w, few, &warm, false).1);
    // Nor is anything read for it: rows of the older file, with nothing of the newer one at hand.
    let keys: Vec<_> = (0..60).map(|i| key(1, 1, 2 + i * 180)).collect();
    let cold = (cost(&w, &keys, &[], true), cost(&w, &keys, &[], false));
    assert_eq!(cold.0.0, [1; 60]);
    assert_eq!(cold.0, cold.1);
}

/// Several runs of keys, some of either file and some over both, and those of a second table.
#[test]
fn runs_over_both_files_find_their_rows() {
    let mut w = world();
    let of_2 = |t| {
        (0..40)
            .map(|i| (key(1, 2, i), t, Some(vec![7])))
            .collect::<Vec<Row>>()
    };
    w.file(0, &of_2(3), &KeyRange::all());
    let run = |from: u32, step: u32, n: u32| (0..n).map(move |i| key(1, 1, from + i * step));
    let keys: Vec<_> = (run(2, 20, 20).chain(run(FAR, 20, 20)))
        .chain((0..20).map(|i| key(1, 2, i)))
        .chain(run(11_900, 2, 20))
        .chain(run(4, 2, 5))
        .collect();
    let want = [[1; 20], [2; 20], [3; 20], [1; 20]].concat();
    let want = [want, vec![1; 5]].concat();
    for warm in [&[][..], &[key(1, 1, 0), key(1, 1, 2), key(1, 2, 0)]] {
        for keys in [
            keys.clone(),
            run(2, 6_250, 1)
                .chain(run(11_900, 2, 20))
                .chain(run(FAR, 2, 20))
                .collect(),
        ] {
            let want = if keys.len() == 41 {
                [vec![1; 21], vec![2; 20]].concat()
            } else {
                want.clone()
            };
            assert_eq!(cost(&w, &keys, warm, true).0, want);
            assert_eq!(cost(&w, &keys, warm, false).0, want);
        }
    }
}

/// A chain cut into two files, whose first has rows left behind its bounds: a gap of one says nothing of the other.
#[test]
fn a_run_goes_on_in_the_next_file_of_a_chain() {
    let mut w = World::new(1024);
    let up_to = |k| KeyRange {
        start: key(1, 1, 0),
        end: Some(key(1, 1, k)),
    };
    let from = |k| KeyRange {
        start: key(1, 1, k),
        end: Some(key(1, 1, 5_000)),
    };
    // So short that the rows on both sides of the first file's end share a block.
    let few = |from, n| {
        let few = rows(from, n, 1).into_iter();
        few.map(|(k, t, _)| (k, t, Some(vec![7])))
            .collect::<Vec<Row>>()
    };
    w.file(1, &[few(90, 5), few(1_000, 5)].concat(), &up_to(200));
    w.file(1, &few(200, 20), &from(200));
    w.file(0, &rows(110, 10, 2), &KeyRange::all());
    let run = |from: u32, n: u32| (0..n).map(move |i| key(1, 1, from + 2 * i));
    let keys: Vec<_> = run(110, 10).chain(run(200, 20)).collect();
    let warm = [key(1, 1, 98), key(1, 1, 110), key(1, 1, 200)];
    let want = [vec![2; 10], vec![1; 20]].concat();
    assert_eq!(cost(&w, &keys, &warm, true).0, want);
}
