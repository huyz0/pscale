//! Shared test helpers: building SSTs in memory, a column extractor and the `BTreeMap` model.
#![allow(dead_code)]

use bytes::Bytes;
use proptest::prelude::*;
use pscale_sst::codec::Codec;
use pscale_sst::read::{Counting, MemObject};
use pscale_sst::zone::ZoneExtractor;
use pscale_sst::{EntryRef, Kind, RangeTombstone, SstMeta, SstWriter, WriterOptions};
use std::cmp::Reverse;
use std::collections::BTreeMap;

/// One entry, owned.
pub type Row = (Vec<u8>, u64, Kind, Vec<u8>);

/// Maps column 7: the value's first 20 bytes (so bounds get truncated), null for empty values.
#[derive(Clone, Copy, Debug, Default)]
pub struct Col7;

impl ZoneExtractor for Col7 {
    fn columns(&self) -> &[u16] {
        &[7]
    }
    fn extract(&self, value: &[u8], _: usize, out: &mut Vec<u8>) -> bool {
        if value.is_empty() {
            return false;
        }
        out.extend_from_slice(&value[..value.len().min(20)]);
        true
    }
}

/// The column 7 value of a row, as the extractor sees it.
pub fn col7(value: &[u8]) -> Option<&[u8]> {
    (!value.is_empty()).then(|| &value[..value.len().min(20)])
}

/// Builds an SST from sorted rows and tombstones.
pub fn build(rows: &[Row], tombs: &[RangeTombstone], opts: WriterOptions) -> (SstMeta, Bytes) {
    let mut w = SstWriter::new(Vec::new(), opts, Col7).unwrap();
    for (k, ts, kind, v) in rows {
        w.add(EntryRef {
            key: k,
            ts: *ts,
            kind: *kind,
            value: v,
        })
        .unwrap();
    }
    for t in tombs {
        w.add_tombstone(t.clone()).unwrap();
    }
    let (m, out) = w.finish().unwrap();
    (m, Bytes::from(out))
}

/// Small blocks and partitions, so small inputs still exercise every edge.
pub fn small_opts(codec: Codec) -> WriterOptions {
    WriterOptions {
        codec,
        block_size: 256,
        index_partition: 200,
        filter_keys: 7,
        prefix_lens: vec![2],
        ..WriterOptions::default()
    }
}

/// A counting in-memory object.
pub fn object(bytes: &Bytes) -> Counting<MemObject> {
    Counting::new(MemObject(bytes.clone()))
}

/// Versions by key, newest first.
pub type Versions = BTreeMap<(Vec<u8>, Reverse<u64>), (Kind, Vec<u8>)>;

/// Every version and range tombstone a bucket holds.
#[derive(Clone, Debug, Default)]
pub struct Model {
    pub versions: Versions,
    pub tombs: Vec<RangeTombstone>,
}

impl Model {
    pub fn add_rows(&mut self, rows: &[Row]) {
        for (k, ts, kind, v) in rows {
            self.versions
                .insert((k.clone(), Reverse(*ts)), (*kind, v.clone()));
        }
    }

    /// The row visible at `t`, if any.
    pub fn get(&self, key: &[u8], t: u64) -> Option<Vec<u8>> {
        let (&(_, Reverse(ts)), (kind, v)) = self
            .versions
            .range((key.to_vec(), Reverse(t))..)
            .next()
            .filter(|((k, _), _)| k.as_slice() == key)?;
        if *kind == Kind::Delete || self.tombs.iter().any(|tb| tb.ts <= t && tb.hides(key, ts)) {
            return None;
        }
        Some(v.clone())
    }

    /// Every row visible at `t`, in key order.
    pub fn visible(&self, t: u64) -> Vec<(Vec<u8>, Vec<u8>)> {
        let keys: std::collections::BTreeSet<_> =
            self.versions.keys().map(|(k, _)| k.clone()).collect();
        keys.into_iter()
            .filter_map(|k| self.get(&k, t).map(|v| (k, v)))
            .collect()
    }
}

/// A proptest configuration with a fixed seed, so every run explores the same cases.
pub fn config(cases: u32) -> ProptestConfig {
    ProptestConfig {
        cases,
        rng_seed: proptest::test_runner::RngSeed::Fixed(0x5C55_7001),
        failure_persistence: None,
        ..ProptestConfig::default()
    }
}

/// Sorted, unique rows over a small key space, with versions that often share a key.
pub fn rows(max: usize, value_len: usize) -> impl Strategy<Value = Vec<Row>> {
    rows_over(max, value_len, 6, 6)
}

/// Like [`rows`], with keys of `1..max_len` bytes from `0..alphabet`.
pub fn rows_over(
    max: usize,
    value_len: usize,
    alphabet: u8,
    max_len: usize,
) -> impl Strategy<Value = Vec<Row>> {
    proptest::collection::btree_map(
        (
            proptest::collection::vec(0u8..alphabet, 1..max_len),
            1u64..40,
        ),
        (
            prop_oneof![4 => Just(Kind::Put), 1 => Just(Kind::Delete)],
            proptest::collection::vec(any::<u8>(), 0..value_len),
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

/// Range tombstones over the same key space.
pub fn tombs(max: usize) -> impl Strategy<Value = Vec<RangeTombstone>> {
    tombs_over(max, 6)
}

/// Like [`tombs`], with bounds from `0..alphabet`.
pub fn tombs_over(max: usize, alphabet: u8) -> impl Strategy<Value = Vec<RangeTombstone>> {
    proptest::collection::vec(
        (
            proptest::collection::vec(0u8..alphabet, 1..4),
            proptest::collection::vec(0u8..alphabet, 1..4),
            1u64..40,
        ),
        0..max,
    )
    .prop_map(|v| {
        v.into_iter()
            .filter(|(a, b, _)| a < b)
            .map(|(start, end, ts)| RangeTombstone { start, end, ts })
            .collect()
    })
}
