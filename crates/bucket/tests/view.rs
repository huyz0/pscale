//! Reads over a view's files against the history they were written from (AC-124 to AC-127).

mod common;

use common::*;
use proptest::prelude::*;
use pscale_bucket::store::sst_key;
use pscale_bucket::{At, Cursor, SCAN_BYTES, View};
use pscale_sst::{KeyRange, RangeTombstone};

/// What a view says of `keys` when asked for those of each database together, in an order and with
/// repeats that `mix` makes, and in the pieces it makes.
fn together(w: &World, v: &View, s: u64, mix: u64) -> Vec<Option<(u64, Option<Vec<u8>>)>> {
    let keys = all_keys();
    let mut got = vec![None; keys.len()];
    let mut n: Vec<usize> = (0..keys.len()).collect();
    if !mix.is_multiple_of(3) {
        n.sort_by_key(|i| (*i as u64 + 1).wrapping_mul(mix | 1) >> 7);
        n.extend_from_within(..5);
    }
    for db in 0..3 {
        let of_db: Vec<usize> = n.iter().copied().filter(|i| i / 12 == db).collect();
        for some in of_db.chunks(1 + (mix % 20) as usize) {
            let asked: Vec<&[u8]> = some.iter().map(|i| &keys[*i][..]).collect();
            let found = w.run(v.get_many(&asked, ts(s))).unwrap();
            assert_eq!(found.len(), some.len());
            for (i, f) in some.iter().zip(found) {
                got[*i] = f.map(|f| (f.ts.as_u64(), f.value.map(|b| b.to_vec())));
            }
        }
    }
    got
}

/// Blocks of an entry or two, and of many.
fn block() -> impl Strategy<Value = usize> {
    prop_oneof![Just(96), Just(4096)]
}

/// Commits: `(db, table, k, value)` at timestamps 1, 2, ...
fn history() -> impl Strategy<Value = Vec<Row>> {
    let row = (
        1u64..4,
        1u32..3,
        0u32..6,
        proptest::option::weighted(0.75, 0usize..40),
    );
    proptest::collection::vec(proptest::collection::vec(row, 1..5), 0..40).prop_map(|commits| {
        let mut out: Vec<Row> = Vec::new();
        for (i, writes) in commits.into_iter().enumerate() {
            let t = i as u64 + 1;
            for (db, table, k, v) in writes {
                let key = key(db, table, k);
                if !out.iter().any(|r| r.0 == key && r.1 == t) {
                    out.push((key, t, v.map(|n| vec![t as u8; n])));
                }
            }
        }
        out
    })
}

fn all_keys() -> Vec<Vec<u8>> {
    let mut v = Vec::new();
    for db in 1..4 {
        for table in 1..3 {
            v.extend((0..6).map(|k| key(db, table, k)));
        }
    }
    v
}

/// Writes `h` as a run up to `run` cut at key `split`, then one L0 file per `per` commits.
fn files(h: &[Row], run: u64, split: usize, per: u64, block: usize) -> World {
    let mut w = World::new(block);
    let mid = all_keys().get(split).cloned().unwrap_or(vec![0xFF]);
    let old = |lo: bool| -> Vec<Row> {
        let mine = h.iter().filter(|r| r.1 <= run && (r.0 < mid) == lo);
        mine.cloned().collect()
    };
    // Cut inside a table: the clip keeps each file to its side, as a split does.
    w.file(1, &old(true), &KeyRange::all());
    w.file(1, &old(false), &KeyRange::all());
    let mut from = run;
    let last = h.iter().map(|r| r.1).max().unwrap_or(0);
    while from < last {
        let part: Vec<Row> = h
            .iter()
            .filter(|r| from < r.1 && r.1 <= from + per)
            .cloned()
            .collect();
        w.file(0, &part, &KeyRange::all());
        from += per;
    }
    w
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1000))]

    #[test]
    fn point_reads_and_scans_equal_the_history(
        h in history(), run in 0u64..40, split in 0usize..36, per in 1u64..12,
        s in 0u64..45, a in 0usize..36, b in 0usize..37, limit in 1usize..40,
        block in block(), n in 1usize..12, mix in any::<u64>(),
    ) {
        let w = files(&h, run, split, per, block);
        let v = w.view();
        for k in all_keys() {
            let got = w.run(v.get(&k, ts(s))).unwrap();
            let got = got.map(|f| (f.ts.as_u64(), f.value.map(|b| b.to_vec())));
            prop_assert_eq!(got, at(&h, &k, s));
        }
        // In a cache that has some of it, and in one that has nothing.
        let all: Vec<_> = all_keys().iter().map(|k| at(&h, k, s)).collect();
        prop_assert_eq!(&together(&w, &v, s, mix), &all);
        prop_assert_eq!(&together(&w, &w.view(), s, mix), &all);
        let keys = all_keys();
        let range = KeyRange { start: keys[a].clone(), end: keys.get(b).cloned() };
        let want: Vec<_> = keys
            .iter()
            .filter(|k| range.contains(k))
            .filter_map(|k| Some((k.clone(), at(&h, k, s)?.1?)))
            .take(limit)
            .collect();
        let mut c = Cursor::new(v.clone(), range.clone(), ts(s));
        prop_assert_eq!(&w.run(rows(&mut c, limit)), &want);
        let mut c = Cursor::new(v, range, ts(s));
        prop_assert_eq!(w.run(rows_in_runs(&mut c, limit, n)), want);
    }

    /// Range tombstones and drops hide what is older than them, wherever it lies.
    #[test]
    fn tombstones_and_drops_hide_older_rows(
        h in history(), split in 0u64..40, t in 1u64..45, s in 0u64..45,
        db in 1u64..4, lo in 0u32..6, hi in 0u32..7, dropped in any::<bool>(),
        block in block(), mix in any::<u64>(),
    ) {
        let hidden = KeyRange::new(&key(db, 1, lo), &key(db, 1, hi));
        let mut w = World::new(block);
        let part = |keep: &dyn Fn(u64) -> bool| -> Vec<Row> {
            h.iter().filter(|r| keep(r.1)).cloned().collect()
        };
        w.file(1, &part(&|c| c <= split), &KeyRange::all());
        let mut tombs = vec![];
        if dropped {
            w.manifest.set.add_drop(&hidden, t, &*w.keys).unwrap();
        } else if !hidden.is_empty() {
            tombs.push(RangeTombstone {
                start: hidden.start.clone(),
                end: hidden.end.clone().unwrap(),
                ts: t,
            });
        }
        w.file_with(0, &part(&|c| c > split), &tombs, &KeyRange::all());
        w.manifest.folded_through = 100;
        let live = |k: &Vec<u8>| -> Option<Vec<u8>> {
            let (ts, v) = at(&h, k, s)?;
            let gone = hidden.contains(k) && ts < t && (dropped || t <= s);
            if gone { None } else { v }
        };
        let v = w.view();
        for k in all_keys() {
            let got = w.run(v.get(&k, ts(s))).unwrap().and_then(|f| f.value);
            prop_assert_eq!(got.map(|b| b.to_vec()), live(&k));
        }
        let got = together(&w, &w.view(), s, mix).into_iter().map(|f| f?.1);
        prop_assert!(got.eq(all_keys().iter().map(live)));
        let want: Vec<_> = all_keys().into_iter().filter_map(|k| Some((k.clone(), live(&k)?))).collect();
        let mut c = Cursor::new(v.clone(), KeyRange::all(), ts(s));
        prop_assert_eq!(&w.run(rows(&mut c, 1000)), &want);
        let mut c = Cursor::new(v, KeyRange::all(), ts(s));
        prop_assert_eq!(w.run(rows_in_runs(&mut c, 1000, 1000)), want);
    }

    /// A clip hides a file's keys outside it, from point reads and from scans.
    #[test]
    fn clips_hide_keys_outside_them(h in history(), db in 0usize..3, a in 0usize..11, n in 1usize..12) {
        let keys = all_keys();
        // Inside one database: a bound across two cannot be sealed.
        let (a, b) = (db * 12 + a, db * 12 + (a + n).min(11));
        let clip = KeyRange::new(&keys[a], &keys[b]);
        let mut w = World::new(4096);
        w.file(1, &h, &clip);
        let v = w.view();
        let live = |k: &&Vec<u8>| clip.contains(k);
        for k in &keys {
            let got = w.run(v.get(k, ts(99))).unwrap().map(|f| f.ts.as_u64());
            prop_assert_eq!(got, live(&k).then(|| at(&h, k, 99)).flatten().map(|v| v.0));
        }
        let got = together(&w, &w.view(), 99, 1).into_iter().map(|f| Some(f?.0));
        let want = |k: &Vec<u8>| Some(at(&h, k, 99).filter(|_| live(&k))?.0);
        prop_assert!(got.eq(keys.iter().map(want)));
        let want: Vec<_> = keys.iter().filter(live)
            .filter_map(|k| Some((k.clone(), at(&h, k, 99)?.1?))).collect();
        let mut c = Cursor::new(v.clone(), KeyRange::all(), ts(99));
        prop_assert_eq!(&w.run(rows(&mut c, 1000)), &want);
        let mut c = Cursor::new(v, KeyRange::all(), ts(99));
        prop_assert_eq!(w.run(rows_in_runs(&mut c, 1000, 1000)), want);
    }
}

fn tombstone(from: &[u8], to: &[u8], ts: u64) -> RangeTombstone {
    RangeTombstone {
        start: from.to_vec(),
        end: to.to_vec(),
        ts,
    }
}

fn row(k: u32, t: u64) -> Row {
    (key(1, 1, k), t, Some(vec![t as u8]))
}

/// A row beats a range tombstone of its own timestamp, whichever file holds which.
#[test]
fn a_row_survives_a_tombstone_of_its_timestamp_in_a_newer_file() {
    let mut w = World::new(4096);
    w.file(1, &[row(1, 5), row(2, 4)], &KeyRange::all());
    let all = tombstone(&key(1, 1, 0), &key(1, 1, 9), 5);
    w.file_with(0, &[row(8, 9)], &[all], &KeyRange::all());
    let v = w.view();
    let get = |k| w.run(v.get(&key(1, 1, k), ts(20))).unwrap().unwrap();
    assert_eq!((get(1).ts, get(1).value.is_some()), (ts(5), true));
    assert_eq!((get(2).ts, get(2).value), (ts(5), None));
    let mut c = Cursor::new(v.clone(), KeyRange::all(), ts(20));
    let keys: Vec<_> = w.run(rows(&mut c, 9)).into_iter().map(|r| r.0).collect();
    assert_eq!(keys, [key(1, 1, 1), key(1, 1, 8)]);
}

/// A tombstone hides nothing outside its file's clip.
#[test]
fn a_clip_cuts_its_files_tombstones() {
    let mut w = World::new(4096);
    let all = tombstone(&key(1, 1, 0), &key(1, 1, 9), 7);
    let clip = KeyRange::new(&key(1, 1, 0), &key(1, 1, 5));
    w.file_with(0, &[row(1, 8)], &[all], &clip);
    w.file(1, &[row(4, 3), row(5, 3), row(8, 3)], &KeyRange::all());
    let v = w.view();
    let live: Vec<_> = (0..9u32)
        .filter(|&k| {
            let f = w.run(v.get(&key(1, 1, k), ts(20))).unwrap();
            f.is_some_and(|f| f.value.is_some())
        })
        .map(|k| key(1, 1, k))
        .collect();
    assert_eq!(live, [key(1, 1, 1), key(1, 1, 5), key(1, 1, 8)]);
    let mut c = Cursor::new(v.clone(), KeyRange::all(), ts(20));
    let keys: Vec<_> = w.run(rows(&mut c, 9)).into_iter().map(|r| r.0).collect();
    assert_eq!(keys, live);
}

/// A fill that failed for one file has not forgotten what it learned from another.
#[test]
fn a_fill_tried_again_still_hides_deleted_rows() {
    let mut w = World::new(4096);
    let old: Vec<Row> = (0..50).map(|k| row(k, 1)).collect();
    w.file(1, &old, &KeyRange::all());
    let most = tombstone(&key(1, 1, 0), &key(1, 1, 47), 5);
    w.file_with(0, &[row(99, 6)], &[most], &KeyRange::all());
    let run = sst_key(BUCKET, w.manifest.set.ssts[0].id);
    let bytes = w.store.peek(&run).unwrap();
    w.run(w.blob.delete(&run, pscale_blob::Priority::Background))
        .unwrap();
    let mut c = Cursor::new(w.view(), KeyRange::all(), ts(9));
    assert_eq!(c.advance().unwrap(), At::Fill);
    assert!(w.run(c.fill()).is_err());
    w.store.poke(&run, bytes);
    let keys: Vec<_> = w.run(rows(&mut c, 99)).into_iter().map(|r| r.0).collect();
    assert_eq!(keys, [47, 48, 49, 99].map(|k| key(1, 1, k)));
}

/// However well a table's values compress and however many files hold it, a scan holds about
/// `SCAN_BYTES` of it.
#[test]
fn a_scan_of_large_values_holds_a_bounded_part_of_them() {
    let mut w = World::new(32 * 1024);
    for f in 0..3u32 {
        let big = |k: u32| (key(1, 1, k * 3 + f), 1, Some(vec![f as u8; 1 << 20]));
        w.file(0, &(0..30).map(big).collect::<Vec<_>>(), &KeyRange::all());
    }
    let (n, most) = held(&w);
    assert_eq!(n, 90);
    assert!(most <= SCAN_BYTES + (3 << 20), "{most} bytes held");
    assert!(most >= SCAN_BYTES / 2, "{most} bytes: reads far too small");
}

/// Reads every row; how many, and the most bytes held.
fn held(w: &World) -> (usize, usize) {
    let mut c = Cursor::new(w.view(), KeyRange::all(), ts(9));
    let (mut n, mut most) = (0, 0);
    loop {
        match c.advance().unwrap() {
            At::Row => n += 1,
            At::Fill => {
                w.run(c.fill()).unwrap();
                most = most.max(c.held_bytes());
            }
            At::End => return (n, most),
        }
    }
}

/// A round grown over small rows does not overshoot where values that compress to nothing
/// begin.
#[test]
fn a_scan_holds_no_more_where_small_rows_turn_into_large_ones() {
    let mut w = World::new(32 * 1024);
    let mut x = 1u64;
    let mut noise = || {
        x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (x >> 56) as u8
    };
    let rows: Vec<Row> = (0..10_060u32)
        .map(|k| {
            let v = if k < 10_000 {
                (0..1_000).map(|_| noise()).collect()
            } else {
                vec![7; 1 << 20]
            };
            (key(1, 1, k), 1, Some(v))
        })
        .collect();
    w.file(0, &rows, &KeyRange::all());
    let (n, most) = held(&w);
    assert_eq!(n, 10_060);
    assert!(most <= SCAN_BYTES, "{most} bytes held");
}

/// Many files share the same bytes.
#[test]
fn a_scan_of_many_files_holds_a_bounded_part_of_them() {
    let mut w = World::new(4 * 1024);
    for f in 0..100u32 {
        let row = |k: u32| (key(1, 1, k * 100 + f), 1, Some(vec![f as u8; 1_000]));
        w.file(0, &(0..300).map(row).collect::<Vec<_>>(), &KeyRange::all());
    }
    let (n, most) = held(&w);
    assert_eq!(n, 30_000);
    assert!(most <= SCAN_BYTES, "{most} bytes held in equal shares");
}

/// Files another leader wrote stand in for older ones only as far as those went, whatever the
/// snapshot: memory was taken with the older ones.
#[test]
fn files_that_stand_in_for_others_show_nothing_newer_than_those_did() {
    let mut w = World::new(96);
    let k = key(1, 1, 1);
    let row = |t: u64| (k.clone(), t, Some(vec![t as u8; 8]));
    w.file(0, &[row(3)], &KeyRange::all());
    let old = w.view();
    w.file(0, &[row(5)], &KeyRange::all());
    let new = || std::sync::Arc::into_inner(w.view()).unwrap();
    for s in [ts(9), pscale_clock::Timestamp::MAX] {
        let newest = w.run(new().get(&k, s)).unwrap().unwrap();
        assert_eq!(newest.ts, ts(5));
        let now = std::sync::Arc::new(new().instead_of(&old));
        let found = w.run(now.get(&k, s)).unwrap().unwrap();
        assert_eq!(found.ts, ts(3));
        // And so do files that stand in for those.
        let next = new().instead_of(&now);
        assert_eq!(w.run(next.get(&k, s)).unwrap().unwrap().ts, ts(3));
    }
}

/// Versions of one key side by side in a block, the first of them too new.
#[test]
fn a_version_below_one_too_new_in_its_block_is_found() {
    let mut w = World::new(4096);
    let rows = |k: u32| {
        (1..4u64)
            .rev()
            .map(move |t| (key(1, 1, k), t, Some(vec![t as u8; 4])))
    };
    w.file(
        0,
        &(0..40).flat_map(rows).collect::<Vec<_>>(),
        &KeyRange::all(),
    );
    for s in 1..4u64 {
        let mut c = Cursor::new(w.view(), KeyRange::all(), ts(s));
        let got = w.run(common::rows(&mut c, 1000));
        let want: Vec<_> = (0..40).map(|k| (key(1, 1, k), vec![s as u8; 4])).collect();
        assert_eq!(got, want);
    }
}

/// A run hands out a block's rows without a step between them, and ends where a step does more:
/// before `until`, before the next row of another file, and at once where rows may be hidden.
#[test]
fn a_run_goes_as_far_as_one_block_answers_alone() {
    let run = |w: &World, until: Option<&[u8]>| {
        let mut c = Cursor::new(w.view(), KeyRange::all(), ts(9));
        while c.advance().unwrap() != At::Row {
            w.run(c.fill()).unwrap();
        }
        let mut n = 0;
        c.run(until, |_, _, _| {
            n += 1;
            true
        })
        .unwrap();
        // The scan goes on after the last row the run gave.
        let rest = w.run(rows(&mut c, 1000)).len();
        (n, rest)
    };
    let mut w = World::new(4096);
    let all = KeyRange::all();
    w.file(1, &(0..40).map(|k| row(k, 1)).collect::<Vec<_>>(), &all);
    assert_eq!(run(&w, None), (39, 0));
    assert_eq!(run(&w, Some(&key(1, 1, 10))), (9, 30));
    w.file(0, &[row(20, 2), row(30, 2)], &all);
    assert_eq!(run(&w, None), (19, 20));
    assert_eq!(run(&w, Some(&key(1, 1, 10))), (9, 30));
    let gone = tombstone(&key(1, 1, 5), &key(1, 1, 6), 3);
    w.file_with(0, &[row(50, 3)], &[gone], &all);
    assert_eq!(run(&w, None), (0, 39));
}
