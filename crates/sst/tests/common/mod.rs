//! Shared test helpers: building SSTs in memory, a column extractor and the `BTreeMap` model.
#![allow(dead_code)]

use bytes::Bytes;
use proptest::prelude::*;
use pscale_sst::codec::Codec;
use pscale_sst::crypt::{Place, SectionKind, open_section};
use pscale_sst::index::Handle;
use pscale_sst::meta::DbSection;
use pscale_sst::read::{Counting, MemObject};
use pscale_sst::zone::ZoneExtractor;
use pscale_sst::{
    EntryRef, Keyring, Kind, RangeTombstone, SstMeta, SstWriter, Uncached, WriterOptions,
};
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::sync::OnceLock;

pub mod testkit {
    use pscale_sst as sst;
    include!("../../src/testkit.rs");
}
pub use testkit::TestKeys;

/// The SST id tests build under unless they pick one.
pub const SST_ID: u128 = 0x5157_0000_0000_0000_0000_0000_0000_0001;

/// The database most tests put their keys in.
pub const DB: u64 = 1;

/// `db ‖ rest`: a key of database `db`.
pub fn key(db: u64, rest: &[u8]) -> Vec<u8> {
    let mut k = db.to_be_bytes().to_vec();
    k.extend_from_slice(rest);
    k
}

/// A keyring shared by tests that never revoke.
pub fn keys() -> &'static TestKeys {
    static KEYS: OnceLock<TestKeys> = OnceLock::new();
    KEYS.get_or_init(TestKeys::new)
}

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
    build_with(keys(), SST_ID, rows, tombs, opts)
}

/// Builds SST `id` under `keys`.
pub fn build_with(
    keys: &dyn Keyring,
    id: u128,
    rows: &[Row],
    tombs: &[RangeTombstone],
    opts: WriterOptions,
) -> (SstMeta, Bytes) {
    let (m, b, _) = build_digest(keys, id, rows, tombs, opts);
    (m, b)
}

/// Like [`build_with`], also returning the content digest: SHA-256 over what the writer's
/// digest sink receives.
pub fn build_digest(
    keys: &dyn Keyring,
    id: u128,
    rows: &[Row],
    tombs: &[RangeTombstone],
    opts: WriterOptions,
) -> (SstMeta, Bytes, [u8; 32]) {
    let digest = std::rc::Rc::new(std::cell::RefCell::new(pscale_crypto::Sha256::new()));
    let sink = digest.clone();
    let mut w = SstWriter::new(Vec::new(), opts, Col7, id, keys)
        .unwrap()
        .with_digest(Box::new(move |b: &[u8]| sink.borrow_mut().update(b)));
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
    let d = std::rc::Rc::try_unwrap(digest)
        .ok()
        .expect("the writer is gone")
        .into_inner()
        .finish();
    (m, Bytes::from(out), d)
}

/// One section's plaintext, opened by hand under `keys`.
pub fn open_part(
    m: &SstMeta,
    bytes: &Bytes,
    keys: &dyn Keyring,
    db: u64,
    kind: SectionKind,
    h: Handle,
) -> pscale_sst::Result<Vec<u8>> {
    let row = m.row(db).unwrap();
    let env = &bytes[h.offset as usize..h.offset as usize + h.len as usize];
    let cipher = keys.sst_cipher(db, row.key_version, m.sst_id)?;
    let place = Place {
        sst_id: m.sst_id,
        db_id: db,
        key_version: row.key_version,
        kind,
        offset: h.offset,
    };
    open_section(env, 1 << 22, &*cipher, &place)
}

/// A database's section, opened by hand.
pub fn section_of(m: &SstMeta, bytes: &Bytes, keys: &dyn Keyring, db: u64) -> DbSection {
    let row = m.row(db).unwrap();
    let h = row.section();
    let plain = open_part(m, bytes, keys, db, SectionKind::Database, h).unwrap();
    DbSection::decode(&plain, row.meta_start, h.offset).unwrap()
}

/// Small blocks and partitions, so small inputs still exercise every edge.
pub fn small_opts(codec: Codec) -> WriterOptions {
    WriterOptions {
        codec,
        block_size: 256,
        index_partition: 200,
        filter_keys: 7,
        prefix_lens: vec![10],
        ..WriterOptions::default()
    }
}

/// A counting in-memory object, decoded on every read.
pub fn object(bytes: &Bytes) -> Uncached<Counting<MemObject>> {
    Uncached(Counting::new(MemObject(bytes.clone())))
}

/// An in-memory object, decoded on every read.
pub fn mem(bytes: &Bytes) -> Uncached<MemObject> {
    Uncached(MemObject(bytes.clone()))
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

/// A generated key in one of two databases, picked by its first byte.
pub fn in_db(k: &[u8]) -> Vec<u8> {
    key(DB + u64::from(k.first().copied().unwrap_or(0) % 2), k)
}
