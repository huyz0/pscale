//! The requests reads make, counted at the store (AC-126, AC-127), and what is left when a file
//! is gone.

mod common;

use common::*;
use pscale_bucket::store::sst_key;
use pscale_bucket::{Cursor, is_gone};
use pscale_sst::KeyRange;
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

fn elapsed(w: &World) -> Duration {
    use pscale_blob::Timer;
    Duration::from_nanos(w.time.now().as_nanos())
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
