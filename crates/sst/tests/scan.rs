//! Range scans: coalesced reads, MVCC-safe zone-map skips and snapshot skips (AC-27 to AC-29).

mod common;

use common::*;
use proptest::prelude::*;
use pscale_sst::codec::Codec;
use pscale_sst::manifest::{SstEntry, SstSet};
use pscale_sst::merge::{self, Version};
use pscale_sst::read::{Counting, MemObject};
use pscale_sst::scan::{MAX_READ, Scan, ScanSpec};
use pscale_sst::zone::{ZonePred, ZoneTest};
use pscale_sst::{KeyRange, Kind, RangeTombstone, Sst, SstMeta, WriterOptions};
use std::ops::Bound;

/// Scans one SST, returning its versions.
fn scan_versions(sst: &Sst<'_>, obj: &Counting<MemObject>, spec: &ScanSpec) -> Vec<Version> {
    pollster::block_on(async {
        let mut scan = Scan::plan(sst, obj, spec).await.unwrap();
        let mut out = Vec::new();
        while let Some(blocks) = scan.next_round(obj).await.unwrap() {
            for b in &blocks {
                merge::block_versions(b, &mut out).unwrap();
            }
        }
        out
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
                    k,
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
            .map(|(start, end, ts)| RangeTombstone { start, end, ts })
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

fn entry(meta: SstMeta, level: u8, seq: u64, clip: KeyRange) -> SstEntry {
    SstEntry {
        id: u128::from(seq) + 1,
        level,
        seq,
        clip,
        meta,
    }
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
            set.ssts.push(entry(m, level, i as u64, KeyRange::all()));
            objs.push(object(&bytes));
        }
        if clip_l1 {
            // A clip hides the L1 SST's keys from [3] on, as after a split.
            set.ssts[0].clip = KeyRange::new(&[], &[3]);
            model.versions.retain(|(k, std::cmp::Reverse(ts)), _| !(k.as_slice() >= [3].as_slice() && *ts < 20));
        }
        let range = KeyRange { start: lo, end: None };
        let mut versions = Vec::new();
        let mut tombs = Vec::new();
        for (i, e) in set.ssts.iter().enumerate() {
            let mut spec = ScanSpec::new(range.clone(), read_ts);
            spec.preds = vec![p.clone()];
            spec.no_older_overlap = !set.has_older_overlap(i, &range);
            let sst = Sst { meta: &e.meta, clip: e.clip.clone() };
            let mut got = scan_versions(&sst, &objs[i], &spec);
            got.retain(|v| e.clip.contains(&v.key));
            versions.extend(got);
            tombs.extend(e.meta.tombstones.iter().cloned().map(|t| clip_tomb(t, &e.clip)));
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
    let rows: Vec<_> = (0..60_000u32)
        .map(|i| {
            let v: Vec<u8> = (0..200)
                .map(|_| {
                    x ^= x << 13;
                    x ^= x >> 7;
                    x ^= x << 17;
                    x as u8
                })
                .collect();
            (format!("row{i:08}").into_bytes(), 3, Kind::Put, v)
        })
        .collect();
    let (m, bytes) = build(&rows, &[], WriterOptions::default());
    let obj = object(&bytes);
    let sst = Sst::new(&m);
    let spec = ScanSpec::new(KeyRange::all(), 9);
    let index_rounds = m.index.len().div_ceil(spec.window) as u64;
    let got = scan_versions(&sst, &obj, &spec);
    assert_eq!(got.len(), rows.len());
    let c = obj.counts();
    let data_reads = c.ranges - m.index.len() as u64;
    let bound = m.data_bytes.div_ceil(MAX_READ) + 1;
    assert!(
        data_reads <= bound,
        "{data_reads} data reads for {} bytes",
        m.data_bytes
    );
    assert!(c.largest <= MAX_READ && c.widest <= 4);
    assert_eq!(c.rounds, index_rounds + data_reads.div_ceil(4));
    // A scan outside the SST reads nothing.
    obj.reset();
    assert!(scan_versions(&sst, &obj, &ScanSpec::new(KeyRange::new(b"x", b"y"), 9)).is_empty());
    assert_eq!(obj.counts().rounds, 0);
    // A short range reads one index partition and one data range.
    obj.reset();
    let few = scan_versions(
        &sst,
        &obj,
        &ScanSpec::new(KeyRange::new(b"row00001000", b"row00001010"), 9),
    );
    assert_eq!(
        few.iter()
            .filter(|v| v.key.as_slice() >= b"row00001000".as_slice()
                && v.key.as_slice() < b"row00001010".as_slice())
            .count(),
        10
    );
    assert_eq!((obj.counts().rounds, obj.counts().ranges), (2, 2));
}

/// AC-29: blocks whose versions are all newer than the snapshot are never fetched.
#[test]
fn blocks_newer_than_the_snapshot_are_not_fetched() {
    let mut rows: Vec<_> = (0..4_000u32)
        .map(|i| {
            (
                format!("a{i:06}").into_bytes(),
                100,
                Kind::Put,
                vec![1; 100],
            )
        })
        .collect();
    rows.extend(
        (0..4_000u32).map(|i| (format!("b{i:06}").into_bytes(), 5, Kind::Put, vec![2; 100])),
    );
    let (m, bytes) = build(
        &rows,
        &[],
        WriterOptions {
            codec: Codec::None,
            ..WriterOptions::default()
        },
    );
    let obj = object(&bytes);
    let sst = Sst::new(&m);
    let got = scan_versions(&sst, &obj, &ScanSpec::new(KeyRange::all(), 50));
    // Only the one block holding both halves brings newer versions along.
    assert_eq!(got.iter().filter(|v| v.ts == 5).count(), 4_000);
    assert!(got.iter().filter(|v| v.ts == 100).count() < 400);
    let index_bytes: u64 = m.index.iter().map(|p| u64::from(p.handle.len)).sum();
    assert!(
        obj.counts().bytes - index_bytes < m.data_bytes * 6 / 10,
        "fetched {} of {}",
        obj.counts().bytes,
        m.data_bytes
    );
}
