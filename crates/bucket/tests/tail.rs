//! Where the last keys of a range begin: about as many as asked for are left from there, and one
//! index partition of each chain of files is read for it.

mod common;

use common::*;
use pscale_sst::KeyRange;

/// Keys `from..to` of table 1, each `step`, with values of `len` bytes.
fn rows(from: u32, to: u32, step: usize, len: usize, t: u64) -> Vec<Row> {
    let keys = (from..to).step_by(step);
    keys.map(|k| (key(1, 1, k), t, Some(vec![k as u8; len])))
        .collect()
}

fn of(from: u32, to: u32) -> KeyRange {
    KeyRange {
        start: key(1, 1, from),
        end: Some(key(1, 1, to)),
    }
}

/// The number at the end of a key.
fn number(k: &[u8]) -> u32 {
    u32::from_be_bytes(k[k.len() - 4..].try_into().unwrap())
}

#[test]
fn a_tail_begins_inside_its_range_and_near_its_end() {
    for len in [10, 200] {
        let mut w = World::new(1024);
        // A run of two files, cut at 3,000, and a newer file of fewer keys.
        w.file(1, &rows(0, 3_000, 1, len, 1), &KeyRange::all());
        w.file(1, &rows(3_000, 6_000, 1, len, 1), &KeyRange::all());
        w.file(0, &rows(0, 6_000, 7, len, 2), &KeyRange::all());
        let v = w.view();
        let (mut found, mut enough) = (0, 0);
        for (from, to) in [
            (0, 6_000),
            (0, 3_100),
            (2_900, 3_100),
            (500, 2_000),
            (10, 12),
        ] {
            for keys in [1, 100, 1_000] {
                let range = of(from, to);
                let Some(at) = w.run(v.tail(&range, keys)).unwrap() else {
                    continue;
                };
                found += 1;
                let at = number(&at);
                assert!((from + 1..to).contains(&at), "{at} of {from}..{to}");
                // As many as asked for, or a block, but where an index partition begins.
                let least = keys.min(500 / len).min((to - from) as usize / 2) as u32;
                enough += u32::from(to - at >= least);
                // Never more than the blocks that hold so many, with one more at each end.
                let most = (keys.div_ceil(128) as u32 + 2) * 1024 / len as u32;
                assert!(to - at <= most, "{} left for {keys} of {len}", to - at);
            }
        }
        assert!(found >= 9 && enough * 4 >= found * 3, "{enough} of {found}");
    }
}

#[test]
fn a_range_with_nothing_before_its_tail_has_none() {
    let mut w = World::new(1024);
    let none = |w: &World, r: &KeyRange| w.run(w.view().tail(r, 100)).unwrap().is_none();
    assert!(none(&w, &of(0, 100)), "no files");
    w.file(1, &rows(100, 200, 1, 10, 1), &KeyRange::all());
    assert!(none(&w, &of(100, 101)), "one key");
    assert!(none(&w, &of(300, 400)), "past the file");
    let other = KeyRange {
        start: key(2, 1, 0),
        end: None,
    };
    assert!(none(&w, &other), "a database it has nothing of");
}

#[test]
fn a_cold_tail_reads_little_of_each_chain_and_a_warm_one_nothing() {
    let mut w = World::new(1024);
    w.file(1, &rows(0, 20_000, 1, 200, 1), &KeyRange::all());
    w.file(1, &rows(20_000, 40_000, 1, 200, 1), &KeyRange::all());
    for t in 0..3 {
        w.file(0, &rows(0, 40_000, 9, 200, 2 + t), &KeyRange::all());
    }
    let v = w.view();
    let g0 = w.gets();
    let first = w.run(v.tail(&of(0, 40_000), 100)).unwrap();
    assert!(first.is_some());
    // Its section and a partition, of the last file of the run and of each newer one.
    assert!(w.gets() - g0 <= 2 * 4, "{} requests", w.gets() - g0);
    let g0 = w.gets();
    assert_eq!(w.run(v.tail(&of(0, 40_000), 100)).unwrap(), first);
    assert_eq!(w.gets(), g0);
}
