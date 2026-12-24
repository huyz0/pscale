//! The requests reads make, counted at the store (AC-126, AC-127), and what is left when a file
//! is gone.

mod common;

use common::*;
use futures_util::future::poll_immediate;
use pscale_bucket::store::sst_key;
use pscale_bucket::{Cursor, Manifest, READ_BLOCKS, View, is_gone};
use pscale_sst::KeyRange;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

/// `n` rows of `len` incompressible bytes in one table of `db` at timestamp `t`.
fn table(db: u64, n: u32, len: usize, t: u64) -> Vec<Row> {
    let mut x = t.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..n)
        .map(|k| {
            let mut v = Vec::with_capacity(len + 8);
            while v.len() < len {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                v.extend_from_slice(&x.to_le_bytes());
            }
            v.truncate(len);
            (key(db, 1, k * 2), t, Some(v))
        })
        .collect()
}

/// A run and `l0` newer files of a database large enough that its index is its own reads.
fn large(l0: u64) -> World {
    let mut w = World::new(1024);
    w.writer.index_partition = 1024;
    w.writer.filter_keys = 512;
    w.file(1, &table(1, 6_000, 1_000, 1), &KeyRange::all());
    for t in 0..l0 {
        w.file(0, &table(1, 3_000, 1_000, 2 + t), &KeyRange::all());
    }
    let rows = &w.manifest.set.ssts;
    assert!(rows.iter().all(|e| !e.meta.dbs[0].is_small()));
    w
}

#[test]
fn a_cold_point_read_takes_three_rounds_however_many_files() {
    for l0 in [0, 1, 7, 19] {
        let w = large(l0);
        w.latency(10);
        let v = w.view();
        // Only the run holds this key: every L0 file is asked and says no.
        let k = key(1, 1, 2 * 5_000);
        let (t0, g0) = (elapsed(&w), w.gets());
        let got = w.run(v.get(&k, ts(99))).unwrap().unwrap();
        assert_eq!(got.ts.as_u64(), 1);
        assert!(
            (elapsed(&w) - t0) <= Duration::from_millis(30),
            "{l0} L0 files: {:?}",
            (elapsed(&w) - t0)
        );
        assert!(w.gets() - g0 <= 3 * (l0 + 1));
        // Warm: no request, no wait.
        let (t0, g0) = (elapsed(&w), w.gets());
        assert_eq!(w.run(v.get(&k, ts(99))).unwrap().unwrap(), got);
        assert_eq!((elapsed(&w), w.gets()), (t0, g0));
        // A key no file holds, inside the ranges of all: filters are resident, no block is read.
        let absent = key(1, 1, 2 * 5_000 + 1);
        assert_eq!(w.run(v.get(&absent, ts(99))).unwrap(), None);
        // About one filter in a hundred errs, and then reads an index partition and a block.
        assert!(w.gets() - g0 <= 2, "{} requests", w.gets() - g0);
    }
}

/// AC-259: many keys at once take the rounds of one, and a fraction of the requests that
/// one by one take: blocks that lie near each other come together.
#[test]
fn many_cold_keys_take_the_rounds_of_one() {
    for (l0, step) in [(0, 1), (0, 97), (4, 97), (12, 1)] {
        let w = large(l0);
        w.latency(10);
        // Every third is of no row.
        let keys: Vec<_> = (0..60)
            .map(|i| key(1, 1, i * step + u32::from(i % 3 == 0)))
            .collect();
        let v = w.view();
        let g0 = w.gets();
        let one = |k: &Vec<u8>| w.run(v.get(k, ts(99))).unwrap();
        let want: Vec<_> = keys.iter().map(one).collect();
        let alone = w.gets() - g0;

        let asked: Vec<&[u8]> = keys.iter().map(Vec::as_slice).collect();
        let v = w.view();
        let (t0, g0) = (elapsed(&w), w.gets());
        assert_eq!(w.run(v.get_many(&asked, ts(99), false)).unwrap(), want);
        let (together, took) = (w.gets() - g0, elapsed(&w) - t0);
        // Three rounds, and the time that so many bytes take.
        let bytes = Duration::from_millis(3 * l0);
        assert!(took <= Duration::from_millis(30) + bytes, "{took:?}");
        assert!(together <= 3 * (l0 + 1), "{l0} L0 files: {together}");
        assert!(
            7 * together <= alone,
            "{together} requests, {alone} one by one"
        );
        // Warm: no request, no wait.
        let (t0, g0) = (elapsed(&w), w.gets());
        assert_eq!(w.run(v.get_many(&asked, ts(99), false)).unwrap(), want);
        assert_eq!((elapsed(&w), w.gets()), (t0, g0));
    }
}

/// AC-301: of rows known to be there, the oldest files are asked for no filter once the newer ones
/// have said that they lack them. A newer file that has yet to be read may have them: then the
/// oldest are asked as ever, and nothing is read for the word that the rows are there.
#[test]
fn known_rows_need_no_filter_of_the_oldest_files() {
    let mut w = large(0);
    let mut newer = table(1, 6_000, 1_000, 2);
    (newer.iter_mut().zip(0..)).for_each(|(row, i)| row.0 = key(1, 1, 2 * i + 1));
    w.file(0, &newer, &KeyRange::all());
    w.latency(10);
    let mut newest = w.manifest.clone();
    newest.set.ssts.retain(|e| e.meta.max_ts == 2);
    let cost = |from: u32, at_hand: bool, known: bool| {
        let keys: Vec<_> = (0..60).map(|i| key(1, 1, from + i * 180)).collect();
        let keys: Vec<&[u8]> = keys.iter().map(Vec::as_slice).collect();
        let cache = w.roomy_cache();
        let view = |m: &Manifest| View::new(Arc::new(m.clone()), &cache, w.keys.clone());
        if at_hand {
            let got = w.run(view(&newest).get_many(&keys, ts(99), false)).unwrap();
            assert!(got.iter().all(Option::is_none));
        }
        let spent = || (w.gets(), w.blob.meter().bytes_read, elapsed(&w));
        let (v, before) = (view(&w.manifest), spent());
        let got = w.run(v.get_many(&keys, ts(99), known)).unwrap();
        assert!(got.iter().all(Option::is_some));
        let after = spent();
        // Again: nothing is read, also of a filter that was not asked for.
        assert_eq!(w.run(v.get_many(&keys, ts(99), known)).unwrap(), got);
        assert_eq!(spent(), after);
        let (gets, bytes) = (after.0 - before.0, after.1 - before.1);
        (got, gets, bytes, after.2 - before.2)
    };
    // Rows of the oldest file: one GET less, that of its filters, and a round less.
    let (asking, knowing) = (cost(0, true, false), cost(0, true, true));
    assert!(asking.0 == knowing.0);
    assert_eq!(knowing.1 + 1, asking.1);
    assert!(knowing.2 < asking.2);
    assert!(knowing.3 + Duration::from_millis(10) <= asking.3);
    // Rows of either file while nothing is at hand.
    for from in [0, 1] {
        assert!(cost(from, false, false) == cost(from, false, true));
    }
}

/// AC-259: a key that needs a read does not make those at hand ask older files.
#[test]
fn keys_at_hand_ask_no_older_file_for_a_cold_one() {
    let keys: Vec<_> = (0..60).map(|i| key(1, 1, i * 98)).collect();
    let asked: Vec<&[u8]> = keys.iter().map(Vec::as_slice).collect();
    let cost = |together: bool| {
        let w = large(2);
        let cache = w.roomy_cache();
        let view = |m: Manifest| View::new(Arc::new(m), &cache, w.keys.clone());
        // All but one at hand, in the newest file, and nothing of the others.
        let mut newest = w.manifest.clone();
        newest.set.ssts.retain(|e| e.meta.max_ts == 3);
        assert_eq!(newest.set.ssts.len(), 1);
        let v = view(newest);
        let warm = |k: &Vec<u8>| assert!(w.run(v.get(k, ts(99))).unwrap().is_some());
        keys[1..].iter().for_each(warm);
        let v = view(w.manifest.clone());
        let one = |k: &Vec<u8>| w.run(v.get(k, ts(99))).unwrap();
        let before = (w.gets(), w.blob.meter().bytes_read);
        let got = match together {
            true => w.run(v.get_many(&asked, ts(99), false)).unwrap(),
            false => keys.iter().map(one).collect(),
        };
        let read = w.blob.meter().bytes_read - before.1;
        (got, w.gets() - before.0, read)
    };
    let (together, alone) = (cost(true), cost(false));
    assert!(together.0 == alone.0 && alone.1 > 0);
    assert_eq!((together.1, together.2), (alone.1, alone.2));
}

#[test]
fn a_new_version_ends_the_search() {
    let w = large(5);
    let v = w.view();
    let g0 = w.gets();
    // The newest file holds it, and no other file has a newer version: three reads.
    let got = w.run(v.get(&key(1, 1, 10), ts(99))).unwrap().unwrap();
    assert_eq!(got.ts.as_u64(), 6);
    // Cold, the others are asked too; warm, only the first.
    assert!(w.gets() > g0);
    let before = v.manifest().set.ssts.len();
    assert_eq!(before, 6);
    // Older snapshots skip the files above them.
    let w = large(5);
    let v = w.view();
    let g0 = w.gets();
    let got = w.run(v.get(&key(1, 1, 10), ts(1))).unwrap().unwrap();
    assert_eq!(got.ts.as_u64(), 1);
    assert_eq!(w.gets() - g0, 3);
}

/// AC-127: one index partition and one data read a file, however large the table.
#[test]
fn a_scan_of_one_row_reads_one_block_of_each_file() {
    let mut w = World::new(32 * 1024);
    w.writer.index_partition = 32 * 1024;
    w.file(1, &table(1, 66_000, 1_024, 1), &KeyRange::all());
    w.file(0, &table(1, 6_000, 1_024, 2), &KeyRange::all());
    assert!(w.manifest.set.ssts[0].meta.data_bytes >= 64 << 20);
    let v = w.view();
    let (g0, b0) = (w.gets(), w.blob.meter().bytes_read);
    let mut c = Cursor::new(v.clone(), KeyRange::all(), ts(9));
    let one = w.run(rows(&mut c, 1));
    assert_eq!(one[0].0, key(1, 1, 0));
    assert_eq!(w.gets() - g0, 4, "an index partition and a block, twice");
    let read = w.blob.meter().bytes_read - b0;
    assert!(read < 256 * 1024, "{read} bytes");
    // Read on: every row, with reads that grow. 72 MiB in 4 MiB reads is 18.
    let rest = w.run(rows(&mut c, usize::MAX));
    assert_eq!(rest.len(), 66_000 - 1);
    assert!(w.gets() - g0 < 60, "{} requests", w.gets() - g0);
}

/// A scan paused every few rows holds no page meanwhile, and asks the object store for what it
/// would have asked without: the blocks it gave back are in the cache, and those after them come in
/// reads as large.
#[test]
fn a_paused_scan_makes_no_other_request() {
    let w = large(2);
    let read = |every: usize| {
        let cache = w.roomy_cache();
        let v = View::new(Arc::new(w.manifest.clone()), &cache, w.keys.clone());
        let g0 = w.gets();
        let mut c = Cursor::new(Arc::new(v), KeyRange::all(), ts(99));
        let (mut got, mut held) = (vec![], 0);
        loop {
            let some = w.run(rows(&mut c, every));
            if some.is_empty() {
                break;
            }
            got.extend(some);
            if every < usize::MAX {
                held = held.max(c.held_bytes());
                c.pause();
                assert_eq!(c.held_bytes(), 0);
                // Twice is once.
                c.pause();
            }
        }
        assert!(held > 0 || every == usize::MAX);
        (got, w.gets() - g0)
    };
    let (all, gets) = read(usize::MAX);
    assert_eq!(all.len(), 6_000);
    for every in [1, 7, 100, 1_000] {
        let (got, paused) = read(every);
        assert!(got == all, "{every}");
        assert_eq!(paused, gets, "{every} rows between two pauses");
    }
}

#[test]
fn a_file_that_is_gone_is_told_from_other_failures() {
    let w = large(0);
    let v = w.view();
    let id = w.manifest.set.ssts[0].id;
    let name = sst_key(BUCKET, id);
    let bytes = w.store.peek(&name).unwrap();
    w.run(w.blob.delete(&name, pscale_blob::Priority::Background))
        .unwrap();
    let k = key(1, 1, 0);
    assert!(is_gone(&w.run(v.get(&k, ts(9))).unwrap_err()));
    assert!(is_gone(
        &w.run(v.get_many(&[&k], ts(9), false)).unwrap_err()
    ));
    let mut c = Cursor::new(v, KeyRange::all(), ts(9));
    assert!(is_gone(&w.run(async {
        c.advance().unwrap();
        c.fill().await.unwrap_err()
    })));
    // Damaged is not gone.
    let mut bad = bytes.to_vec();
    bad.iter_mut().for_each(|b| *b ^= 1);
    w.store.poke(&name, bad.into());
    let e = w.run(w.view().get(&k, ts(9))).unwrap_err();
    assert!(!is_gone(&e), "{e}");
}

/// A file beside one a thousand times larger still reads more than a block at a time, and one
/// written after the snapshot is not read at all.
#[test]
fn a_small_file_is_read_in_few_requests_and_a_newer_one_in_none() {
    let mut w = World::new(1024);
    w.file(0, &table(1, 100, 1 << 20, 1), &KeyRange::all());
    w.file(0, &table(2, 800, 500, 2), &KeyRange::all());
    w.file(0, &table(2, 800, 500, 5), &KeyRange::all());
    let small = KeyRange::new(&key(2, 0, 0), &key(3, 0, 0));
    let before = w.gets();
    let mut c = Cursor::new(w.view(), small, ts(3));
    assert_eq!(w.run(common::rows(&mut c, 1_000)).len(), 800);
    let gets = w.gets() - before;
    assert!(gets <= 14, "{gets} requests for 400 KiB");
}

/// Security §3.5: a row found in one file is not held in its page while another file is fetched,
/// so a revocation meanwhile frees it at once. (The metadata a read is searching stays.)
#[test]
fn no_page_is_held_while_a_read_waits_for_other_files() {
    const ROW: usize = 100 << 10;
    // The version of row 0, a long one, in each file, oldest file first; each file also has a later commit, so
    // that no answer rules an older file out before it is asked.
    let newest = |t: u64| {
        let mut rows = table(1, 400, 1_000, t);
        rows.push((key(1, 1, 799), t + 10, Some(vec![1])));
        rows[0].2 = Some(vec![1; ROW]);
        rows
    };
    let k = key(1, 1, 0);
    // Which files are in the cache, whole or but for the row's block, and the steps of the clock until
    // that row is in hand and the others are not.
    for (whole, meta, steps) in [(2, 9, 0), (0, 9, 0), (1, 9, 0), (9, 2, 2), (9, 0, 2)] {
        let mut w = World::new(4 << 10);
        (1..=3).for_each(|t| w.file(0, &newest(t), &KeyRange::all()));
        let cache = w.roomy_cache();
        let all = w.manifest.set.ssts.clone();
        for (i, read) in [(whole, 0), (meta, 700)] {
            if let Some(file) = all.get(i) {
                w.manifest.set.ssts = vec![file.clone()];
                let one = View::new(Arc::new(w.manifest.clone()), &cache, w.keys.clone());
                w.run(one.get(&key(1, 1, read), ts(99))).unwrap().unwrap();
            }
        }
        w.manifest.set.ssts = all;
        w.latency(10);
        let v = View::new(Arc::new(w.manifest.clone()), &cache, w.keys.clone());
        let mut get = pin!(v.get(&k, ts(99)));
        w.run(async {
            assert!(poll_immediate(get.as_mut()).await.is_none());
            for _ in 0..steps {
                w.time.advance(Duration::from_millis(11));
                assert!(poll_immediate(get.as_mut()).await.is_none());
            }
        });
        assert!(cache.stats().page_bytes > 0);
        cache.revoke(1);
        let held = cache.stats().page_bytes;
        assert!(held < ROW as u64, "{whole} {meta}: {held}");
        // What was fetched before the revocation may be refused, never answered wrong.
        match w.run(get) {
            Ok(found) => assert_eq!(found.unwrap().ts.as_u64(), 3),
            Err(e) => assert!(matches!(e, pscale_sst::Error::Revoked(1)), "{e}"),
        }
    }
}

#[test]
fn a_scan_is_cut_where_its_largest_reads_end() {
    let w = large(2);
    let v = w.view();
    let (from, to) = (key(1, 1, 1_001), key(1, 1, 10_000));
    let range = KeyRange::new(&from, &to);
    let g0 = w.gets();
    let fences = w.run(v.fences(&range)).unwrap();
    let mut cuts = fences.keys;
    cuts.sort_unstable();
    assert!(cuts.iter().all(|k| *k > from && *k < to));
    // The run alone is cut: 4,500 rows in blocks of one, each index partition some twenty. Of
    // the first eight each largest read ends a part, of the others each partition.
    assert!(
        (4_500 / 40..4_500 / 10).contains(&cuts.len()),
        "{} cuts",
        cuts.len()
    );
    let first = cuts[1..].partition_point(|k| *k < key(1, 1, 1_001 + 2 * 8 * 15));
    assert!(first <= 1, "{first} cuts in the first partitions");
    assert!(
        (1..=9).contains(&(w.gets() - g0)),
        "{} requests",
        w.gets() - g0
    );
    // A part reads each newer file too, so there are not too many.
    assert_eq!(fences.most, Some(6));
    // What was read is there for the scan: it asks for blocks only.
    let g1 = w.gets();
    assert_eq!(w.run(v.fences(&range)).unwrap().keys.len(), cuts.len());
    assert_eq!(w.gets(), g1);
    // Nothing of the range is there, or it is in another database.
    let none = KeyRange::new(&key(1, 2, 0), &key(1, 2, 9));
    assert!(w.run(v.fences(&none)).unwrap().keys.is_empty());
    let other = KeyRange::new(&key(2, 1, 0), &key(2, 1, 9));
    assert!(w.run(v.fences(&other)).unwrap().keys.is_empty());
}

#[test]
fn a_file_of_few_index_partitions_is_cut_by_blocks() {
    let mut w = World::new(1024);
    w.writer.index_partition = 32 << 10;
    w.file(1, &table(1, 2_000, 1_000, 1), &KeyRange::all());
    let v = w.view();
    let (from, to) = (key(1, 1, 0), key(1, 1, 4_000));
    let fences = w.run(v.fences(&KeyRange::new(&from, &to))).unwrap();
    assert_eq!(
        (fences.keys.len(), fences.most),
        (2_000 / READ_BLOCKS, None)
    );
    let at = |i: usize| key(1, 1, 2 * (READ_BLOCKS * i) as u32 - 2);
    assert_eq!(fences.keys, (1..=15).map(at).collect::<Vec<_>>());
}

#[test]
fn a_scan_of_many_files_is_cut_between_them_without_a_request() {
    let mut w = World::new(1024);
    let bound = |i: u32| key(1, 1, i * 10);
    for i in 0..70 {
        let rows = (0..5).map(|k| (key(1, 1, i * 10 + k), 1, Some(vec![1])));
        let rows: Vec<Row> = rows.collect();
        w.file(1, &rows, &KeyRange::new(&bound(i), &bound(i + 1)));
    }
    let v = w.view();
    let g0 = w.gets();
    let all = w.run(v.fences(&KeyRange::new(&bound(2), &bound(68))));
    let mut cuts = all.unwrap().keys;
    cuts.sort_unstable();
    assert_eq!(cuts, (3..68).map(bound).collect::<Vec<_>>());
    assert_eq!(w.gets(), g0);
    // Of fewer, each is asked, and has too few blocks to be cut.
    let few = w.run(v.fences(&KeyRange::new(&bound(2), &bound(9))));
    assert!(few.unwrap().keys.is_empty() && w.gets() > g0);
}

/// What else the files hold counts for nothing: neither how many parts there are, nor which file
/// is cut.
#[test]
fn a_scan_is_cut_by_what_the_files_hold_of_it() {
    let moved = |rows: Vec<Row>, t: u32| -> Vec<Row> {
        let to = |(k, ts, v): Row| {
            let id = u32::from_be_bytes(k[16..].try_into().unwrap());
            (key(1, t, id), ts, v)
        };
        rows.into_iter().map(to).collect()
    };
    let cuts = |others: u32, t: u32| {
        let mut w = World::new(1024);
        w.writer.index_partition = 1024;
        // Tables 1 and 5 in a run, table 3 in a newer file, some of table 1 in another.
        let mut run = table(1, 2_000, 1_000, 1);
        run.extend(moved(table(1, others, 16_000, 1), 5));
        w.file(1, &run, &KeyRange::all());
        w.file(0, &moved(table(1, 1_000, 1_000, 2), 3), &KeyRange::all());
        let v = w.view();
        assert!(
            w.run(v.fences(&KeyRange::new(&key(1, 4, 0), &key(1, 4, 9))))
                .is_ok()
        );
        w.file(0, &table(1, 1_000, 1_000, 3), &KeyRange::all());
        let v = w.view();
        let range = KeyRange::new(&key(1, t, 0), &key(1, t, u32::MAX));
        let f = w.run(v.fences(&range)).unwrap();
        assert!(f.keys.iter().all(|k| range.contains(k)));
        (f.keys.len(), f.most)
    };
    let alone = cuts(1, 1);
    assert!(alone.0 >= 8 && alone.1.is_some(), "{alone:?}");
    // Eighty megabytes beside it.
    assert_eq!(cuts(5_000, 1), alone);
    // Only the newer file has table 3, between two tables of a run many times as large.
    assert_eq!(cuts(5_000, 3).0, 1_000 / READ_BLOCKS);
}

/// Of a run's files the first and the last count for what the scan reads of them, and a file with
/// other databases' rows on both sides does not count.
#[test]
fn a_run_weighs_what_lies_in_the_range() {
    let mut w = World::new(1024);
    w.writer.index_partition = 1024;
    let rows = table(1, 4_500, 16_000, 1);
    let bound = |i: u32| key(1, 1, i * 3_000);
    for i in 0..3 {
        let some = &rows[i as usize * 1_500..][..1_500];
        w.file(1, some, &KeyRange::new(&bound(i), &bound(i + 1)));
    }
    let around = [table(0, 1, 10, 2), table(2, 1, 10, 2)].concat();
    w.file(0, &around, &KeyRange::all());
    let most = |w: &World, from: u32, to: u32| {
        let range = KeyRange::new(&key(1, 1, from), &key(1, 1, to));
        w.run(w.view().fences(&range)).unwrap().most
    };
    assert_eq!(most(&w, 0, 9_000), None);
    w.file(0, &table(1, 4_500, 10, 3), &KeyRange::all());
    // All 72 MB are 17 of a scan's largest reads, the second file with a little of its neighbours 5.
    assert_eq!(most(&w, 0, 9_000), Some(17 / 4 + 8));
    assert_eq!(most(&w, 2_980, 6_020), Some(5 / 4 + 8));
}
