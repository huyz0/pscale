//! Range scans: coalesced reads, MVCC-safe zone-map skips and snapshot skips (AC-27 to AC-29).

mod common;

use common::*;
use proptest::prelude::*;
use pscale_sst::Uncached;
use pscale_sst::codec::Codec;
use pscale_sst::manifest::{SstEntry, SstSet};
use pscale_sst::merge::{self, Version};
use pscale_sst::read::{Counting, MemObject};
use pscale_sst::scan::{MAX_READ, Scan, ScanSpec};
use pscale_sst::zone::{ZonePred, ZoneTest};
use pscale_sst::{KeyRange, Kind, RangeTombstone, Sst, SstMeta, WriterOptions};
use std::ops::Bound;

/// Scans one SST, returning its versions.
fn scan_versions(
    sst: &Sst<'_>,
    obj: &Uncached<Counting<MemObject>>,
    spec: &ScanSpec,
) -> (Vec<Version>, Vec<RangeTombstone>) {
    pollster::block_on(async {
        let mut scan = Scan::plan(sst, obj, spec).await.unwrap();
        let mut out = Vec::new();
        while let Some(blocks) = scan.next_round(sst, obj).await.unwrap() {
            for b in &blocks {
                merge::block_versions(b, &mut out).unwrap();
            }
        }
        (out, scan.tombstones().to_vec())
    })
}

fn value_rows(max: usize, ts: std::ops::Range<u64>) -> impl Strategy<Value = Vec<Row>> {
    proptest::collection::btree_map(
        (proptest::collection::vec(0u8..5, 1..4), ts),
        (
            prop_oneof![5 => Just(Kind::Put), 1 => Just(Kind::Delete)],
            proptest::collection::vec(0u8..4, 0..24),
        ),
        0..max,
    )
    .prop_map(|m| {
        let mut v: Vec<Row> = m
            .into_iter()
            .map(|((k, ts), (kind, val))| {
                (
                    in_db(&k),
                    ts,
                    kind,
                    if kind == Kind::Put { val } else { Vec::new() },
                )
            })
            .collect();
        v.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
        v
    })
}

fn tombs_in(ts: std::ops::Range<u64>) -> impl Strategy<Value = Vec<RangeTombstone>> {
    proptest::collection::vec(
        (
            proptest::collection::vec(0u8..5, 1..3),
            proptest::collection::vec(0u8..5, 1..3),
            ts,
        ),
        0..2,
    )
    .prop_map(|v| {
        v.into_iter()
            .filter(|(a, b, _)| a < b)
            .map(|(start, end, ts)| {
                let db = &in_db(&start)[..8];
                RangeTombstone {
                    start: [db, &start[..]].concat(),
                    end: [db, &end[..]].concat(),
                    ts,
                }
            })
            .collect()
    })
}

fn pred() -> impl Strategy<Value = ZonePred> {
    let b = || {
        prop_oneof![
            Just(Bound::Unbounded),
            proptest::collection::vec(0u8..4, 0..22).prop_map(Bound::Included),
            proptest::collection::vec(0u8..4, 0..22).prop_map(Bound::Excluded),
        ]
    };
    prop_oneof![
        5 => (b(), b()).prop_map(|(lo, hi)| ZonePred { col: 7, test: ZoneTest::Range(lo, hi) }),
        1 => Just(ZonePred { col: 7, test: ZoneTest::IsNull }),
    ]
}

fn entry(meta: SstMeta, level: u8, seq: u64, clip: &KeyRange) -> SstEntry {
    SstEntry::new(level, seq, clip, meta, keys()).unwrap()
}

proptest! {
    #![proptest_config(config(128))]

    /// AC-28, AC-29: over an L1 SST and two newer L0 SSTs with overwrites, deletes and range
    /// tombstones, a zone-predicate scan at any snapshot returns exactly the model's visible
    /// rows that satisfy the predicate. A skip that resurrected a stale version, or dropped a
    /// shadowing one, would differ.
    #[test]
    fn zone_skipping_scans_equal_the_model(
        l1 in value_rows(120, 1..20), l1t in tombs_in(1..20),
        a in value_rows(60, 20..30), at in tombs_in(20..30),
        b in value_rows(60, 30..40), bt in tombs_in(30..40),
        p in pred(), read_ts in 0u64..42, lo in proptest::collection::vec(0u8..5, 0..2),
        clip_l1 in any::<bool>(),
    ) {
        let opts = WriterOptions { block_size: 96, index_partition: 160, filter_keys: 5, codec: Codec::Lz4, ..WriterOptions::default() };
        let mut model = Model::default();
        let mut set = SstSet::default();
        let mut objs = Vec::new();
        for (i, (rows, tombs, level)) in [(&l1, &l1t, 1u8), (&a, &at, 0), (&b, &bt, 0)].into_iter().enumerate() {
            model.add_rows(rows);
            model.tombs.extend(tombs.iter().cloned());
            let (m, bytes) = build(rows, tombs, opts.clone());
            set.ssts.push(entry(m, level, i as u64, &KeyRange::all()));
            objs.push(object(&bytes));
        }
        if clip_l1 {
            // A clip hides the L1 SST's keys from [3] in the second database on, as after a split.
            let cut = key(DB + 1, &[3]);
            let e = &set.ssts[0];
            set.ssts[0] = entry(e.meta.clone(), 1, 0, &KeyRange::new(&[], &cut));
            model.versions.retain(|(k, std::cmp::Reverse(ts)), _| !(*k >= cut && *ts < 20));
        }
        let lo = if lo.is_empty() { lo } else { in_db(&lo) };
        let range = KeyRange { start: lo, end: None };
        let mut versions = Vec::new();
        let mut tombs = Vec::new();
        for (i, e) in set.ssts.iter().enumerate() {
            let mut spec = ScanSpec::new(range.clone(), read_ts);
            spec.preds = vec![p.clone()];
            spec.no_older_overlap = !set.has_older_overlap(i, &range, u64::MAX);
            let clip = e.clip.bounds();
            let sst = Sst { meta: &e.meta, clip: clip.clone(), keys: keys() };
            let (mut got, t) = scan_versions(&sst, &objs[i], &spec);
            got.retain(|v| clip.contains(&v.key));
            versions.extend(got);
            tombs.extend(t.into_iter().map(|t| clip_tomb(t, &clip)));
        }
        let got: Vec<(Vec<u8>, Vec<u8>)> = merge::visible(versions, &tombs, read_ts)
            .into_iter()
            .filter(|(k, v)| range.contains(k) && p.matches(col7(v)))
            .map(|(k, v)| (k, v.to_vec()))
            .collect();
        let want: Vec<_> = model.visible(read_ts).into_iter().filter(|(k, v)| range.contains(k) && p.matches(col7(v))).collect();
        prop_assert_eq!(got, want);
    }
}

proptest! {
    #![proptest_config(config(128))]

    /// OQ-54: commits fold out of timestamp order, so an L0 SST newer by seq can hold
    /// older versions, and commits above the fold's closed timestamp may still be unfolded.
    /// With the newer versions in the SST of lower seq, timestamps that overlap or not, and
    /// unfolded commits above `folded` on the SSTs' keys read beside them, predicate scans
    /// whose skips are decided by `has_older_overlap` equal the model at every snapshot.
    #[test]
    fn zone_skips_follow_timestamps_not_seq(
        a in value_rows(60, 15..35), at in tombs_in(15..35),
        b in value_rows(60, 25..45), bt in tombs_in(25..45),
        disjoint in any::<bool>(),
        m in proptest::collection::vec((any::<proptest::sample::Index>(), 1u64..10, proptest::collection::vec(0u8..4, 0..24)), 0..20),
        folded in prop_oneof![0u64..47, Just(47u64)],
        p in pred(), read_ts in 0u64..48,
    ) {
        let opts = WriterOptions { block_size: 96, index_partition: 160, filter_keys: 5, codec: Codec::Lz4, ..WriterOptions::default() };
        // One version per (key, ts) across the SSTs and the unfolded commits.
        let mut seen = std::collections::BTreeSet::new();
        let mut once = |rows: &[Row], keep: &dyn Fn(&Row) -> bool| -> Vec<Row> {
            rows.iter().filter(|r| keep(r) && seen.insert((r.0.clone(), r.1))).cloned().collect()
        };
        // Overlapping timestamps, or (so that skips happen) a below 30 and b from 30.
        let b = once(&b, &|r| !disjoint || r.1 >= 30);
        let a = once(&a, &|r| !disjoint || r.1 < 30);
        // Unfolded commits, all above the closed timestamp, on keys the SSTs hold.
        let pool: Vec<&Vec<u8>> = a.iter().chain(&b).map(|r| &r.0).collect();
        let m: Vec<Row> = if pool.is_empty() {
            Vec::new()
        } else {
            m.iter().map(|(i, off, v)| (pool[i.index(pool.len())].clone(), folded + off, Kind::Put, v.clone())).collect()
        };
        let unfolded = once(&m, &|_| true);
        let mut model = Model::default();
        let mut set = SstSet::default();
        let mut objs = Vec::new();
        // b, mostly the newer versions, at seq 1; a, mostly the older, folded later at seq 2.
        for (seq, rows, tombs) in [(1u64, &b, &bt), (2, &a, &at)] {
            model.add_rows(rows);
            model.tombs.extend(tombs.iter().cloned());
            let (m, bytes) = build(rows, tombs, opts.clone());
            set.ssts.push(entry(m, 0, seq, &KeyRange::all()));
            objs.push(object(&bytes));
        }
        model.add_rows(&unfolded);
        let range = KeyRange::all();
        let mut versions: Vec<Version> = unfolded
            .iter()
            .map(|(k, ts, kind, v)| Version { key: k.clone(), ts: *ts, kind: *kind, value: v.clone().into(), excluded: false })
            .collect();
        let mut tombs = Vec::new();
        for (i, e) in set.ssts.iter().enumerate() {
            let mut spec = ScanSpec::new(range.clone(), read_ts);
            spec.preds = vec![p.clone()];
            spec.no_older_overlap = !set.has_older_overlap(i, &range, folded);
            let sst = Sst { meta: &e.meta, clip: KeyRange::all(), keys: keys() };
            let (got, t) = scan_versions(&sst, &objs[i], &spec);
            versions.extend(got);
            tombs.extend(t);
        }
        let got: Vec<(Vec<u8>, Vec<u8>)> = merge::visible(versions, &tombs, read_ts)
            .into_iter()
            .filter(|(_, v)| p.matches(col7(v)))
            .map(|(k, v)| (k, v.to_vec()))
            .collect();
        let want: Vec<_> = model.visible(read_ts).into_iter().filter(|(_, v)| p.matches(col7(v))).collect();
        prop_assert_eq!(got, want);
    }
}

/// A tombstone clipped to its SST's clip (an empty one when they do not meet).
fn clip_tomb(t: RangeTombstone, clip: &KeyRange) -> RangeTombstone {
    let r = KeyRange::new(&t.start, &t.end).intersect(clip);
    RangeTombstone {
        start: r.start.clone(),
        end: r.end.unwrap_or(t.end).max(r.start),
        ts: t.ts,
    }
}

/// AC-27: a full scan coalesces into reads of at most 4 MiB, at most four a round, and no more
/// than ⌈B / 4 MiB⌉ + 1 data reads.
#[test]
fn full_scans_coalesce_into_few_bounded_reads() {
    let mut x = 0x9E37_79B9u64;
    let rows: Vec<_> = (0..40_000u32)
        .map(|i| {
            let v: Vec<u8> = (0..200)
                .map(|_| {
                    x ^= x << 13;
                    x ^= x >> 7;
                    x ^= x << 17;
                    x as u8
                })
                .collect();
            (key(DB, format!("row{i:08}").as_bytes()), 3, Kind::Put, v)
        })
        .collect();
    let (m, bytes) = build(&rows, &[], WriterOptions::default());
    let row = m.row(DB).unwrap();
    assert!(row.is_small(), "one region read holds the whole index");
    let obj = object(&bytes);
    let sst = Sst::new(&m, keys());
    let spec = ScanSpec::new(KeyRange::all(), 9);
    let (got, _) = scan_versions(&sst, &obj, &spec);
    assert_eq!(got.len(), rows.len());
    let c = obj.0.counts();
    let data_reads = c.ranges - 1;
    let bound = m.data_bytes.div_ceil(MAX_READ) + 1;
    assert!(
        data_reads <= bound,
        "{data_reads} data reads for {} bytes",
        m.data_bytes
    );
    assert!(c.largest <= MAX_READ && c.widest <= 4);
    assert_eq!(c.rounds, 1 + data_reads.div_ceil(4));
    // A scan outside the SST reads nothing.
    obj.0.reset();
    let other = KeyRange::new(&key(DB + 1, b"x"), &key(DB + 1, b"y"));
    assert!(
        scan_versions(&sst, &obj, &ScanSpec::new(other, 9))
            .0
            .is_empty()
    );
    assert_eq!(obj.0.counts().rounds, 0);
    // A short range reads the region and one data range.
    obj.0.reset();
    let (lo, hi) = (key(DB, b"row00001000"), key(DB, b"row00001010"));
    let (few, _) = scan_versions(&sst, &obj, &ScanSpec::new(KeyRange::new(&lo, &hi), 9));
    assert_eq!(few.iter().filter(|v| v.key >= lo && v.key < hi).count(), 10);
    assert_eq!((obj.0.counts().rounds, obj.0.counts().ranges), (2, 2));
}

/// AC-27: a large database's scan reads its index partitions in rounds of the window, then its
/// data.
#[test]
fn a_large_database_scans_its_index_in_windows() {
    let rows: Vec<_> = (0..20_000u32)
        .map(|i| {
            (
                key(DB, format!("row{i:08}").as_bytes()),
                3,
                Kind::Put,
                vec![7; 100],
            )
        })
        .collect();
    let opts = WriterOptions {
        index_partition: 200,
        filter_keys: 16,
        ..WriterOptions::default()
    };
    let (m, bytes) = build(&rows, &[], opts);
    let row = m.row(DB).unwrap();
    assert!(row.large.is_some());
    let obj = object(&bytes);
    let sst = Sst::new(&m, keys());
    let (got, _) = scan_versions(&sst, &obj, &ScanSpec::new(KeyRange::all(), 9));
    assert_eq!(got.len(), rows.len());
    assert!(obj.0.counts().widest <= 4);
}

/// AC-29: blocks whose versions are all newer than the snapshot are never fetched.
#[test]
fn blocks_newer_than_the_snapshot_are_not_fetched() {
    let mut rows: Vec<_> = (0..4_000u32)
        .map(|i| {
            (
                key(DB, format!("a{i:06}").as_bytes()),
                100,
                Kind::Put,
                vec![1; 100],
            )
        })
        .collect();
    rows.extend((0..4_000u32).map(|i| {
        (
            key(DB, format!("b{i:06}").as_bytes()),
            5,
            Kind::Put,
            vec![2; 100],
        )
    }));
    let (m, bytes) = build(
        &rows,
        &[],
        WriterOptions {
            codec: Codec::None,
            ..WriterOptions::default()
        },
    );
    let obj = object(&bytes);
    let sst = Sst::new(&m, keys());
    let (got, _) = scan_versions(&sst, &obj, &ScanSpec::new(KeyRange::all(), 50));
    // Only the one block holding both halves brings newer versions along.
    assert_eq!(got.iter().filter(|v| v.ts == 5).count(), 4_000);
    assert!(got.iter().filter(|v| v.ts == 100).count() < 400);
    let region = u64::from(m.row(DB).unwrap().meta_len);
    assert!(
        obj.0.counts().bytes - region < m.data_bytes * 6 / 10,
        "fetched {} of {}",
        obj.0.counts().bytes,
        m.data_bytes
    );
}

/// A ramping scan's rounds start at `first_blocks` and double, decode to `round_bytes` at most, also where
/// blocks grow, and return what a scan in one go does. Its index partitions are read as it
/// comes to them, and `within` is said only of blocks that end before the range does.
#[test]
fn a_ramping_scan_grows_to_its_bytes_and_reads_the_index_as_it_goes() {
    // 4,000 rows of 100 bytes, then 40 of 20,000 that compress to nothing.
    let rows: Vec<Row> = (0..4_040u32)
        .map(|i| {
            let len = if i < 4_000 { 100 } else { 20_000 };
            (in_db(&i.to_be_bytes()), 1, Kind::Put, vec![7; len])
        })
        .collect();
    let opts = WriterOptions {
        block_size: 1_024,
        index_partition: 512,
        ..small_opts(Codec::Lz4)
    };
    let (meta, bytes) = build(&rows, &[], opts);
    let sst = Sst::new(&meta, keys());
    let end = in_db(&4_030u32.to_be_bytes());
    let range = KeyRange::new(&in_db(&[]), &end);
    let mut spec = ScanSpec::new(range.clone(), 9);
    let whole = scan_versions(&sst, &object(&bytes), &spec).0;
    (spec.first_blocks, spec.round_bytes) = (2, 64 << 10);
    let obj = object(&bytes);
    let mut scan = pollster::block_on(Scan::plan(&sst, &obj, &spec)).unwrap();
    assert!(scan.reads().is_empty(), "no index partition read yet");
    let (mut sizes, mut got) = (Vec::new(), Vec::new());
    while let Some(blocks) = pollster::block_on(scan.next_round(&sst, &obj)).unwrap() {
        if sizes.is_empty() {
            assert!(
                obj.0.counts().bytes < 16 << 10,
                "a first round reads little"
            );
        }
        sizes.push(blocks.iter().map(|b| b.data.len()).sum::<usize>());
        for b in &blocks {
            let mut vs = Vec::new();
            merge::block_versions(b, &mut vs).unwrap();
            assert!(!b.within || vs.iter().all(|v| v.key < end));
            got.append(&mut vs);
        }
    }
    let inside = |vs: Vec<Version>| vs.into_iter().filter(|v| v.key < end).collect::<Vec<_>>();
    assert_eq!(inside(got), inside(whole));
    assert!(sizes[0] < 3 << 10 && sizes[2] > 2 * sizes[0], "{sizes:?}");
    let most = *sizes.iter().max().unwrap();
    assert!((56 << 10..=64 << 10).contains(&most), "{sizes:?}");
    // The last rounds are three of the large blocks each: none overshot as they began.
    assert!(sizes[sizes.len() - 5] > 60_000, "{sizes:?}");
}
