//! A bucket in miniature: an object store with a meter, files written from a flat history, and
//! the model that history is read by.
#![allow(dead_code)]

use std::cmp::Reverse;
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use pscale_blob::{
    Blob, BlobSettings, BudgetSettings, ClassLimits, MemStore, VirtualTime, block_on,
};
use pscale_bucket::manifest::Manifest;
use pscale_bucket::store::sst_key;
use pscale_bucket::{At, Cursor, View};
use pscale_cache::{Cache, CacheSettings, PageLock, PageSettings};
use pscale_clock::Timestamp;
use pscale_crypto::{Key, MacKey};
use pscale_sst::block::Key as RowKey;
use pscale_sst::manifest::SstEntry;
use pscale_sst::zone::NoZones;
use pscale_sst::{EntryRef, KeyRange, Keyring, Kind, RangeTombstone, SstWriter, WriterOptions};

pub mod testkit {
    use pscale_sst as sst;
    include!("../../../sst/src/testkit.rs");
}
pub use testkit::TestKeys;

/// `(key, ts, value)`; no value is a delete.
pub type Row = (Vec<u8>, u64, Option<Vec<u8>>);

pub fn ts(t: u64) -> Timestamp {
    Timestamp::from_u64(t)
}

pub fn mac() -> std::sync::Arc<MacKey> {
    MacKey::new(&Key::from_bytes([3; 32])).into()
}

/// `db | table | index 0 | k`, the key shape of a row.
pub fn key(db: u64, table: u32, k: u32) -> Vec<u8> {
    let mut v = db.to_be_bytes().to_vec();
    v.extend_from_slice(&table.to_be_bytes());
    v.extend_from_slice(&0u32.to_be_bytes());
    v.extend_from_slice(&k.to_be_bytes());
    v
}

/// No request limit: tests count requests, they do not wait for tokens.
fn unlimited() -> BlobSettings {
    let c = ClassLimits {
        peak_per_s: 1e9,
        sustained_per_s: 1e9,
    };
    BlobSettings {
        budget: BudgetSettings {
            put: c,
            get: c,
            ..BudgetSettings::default()
        },
        hedge: None,
        ..BlobSettings::default()
    }
}

pub struct World {
    pub time: Arc<VirtualTime>,
    pub store: MemStore,
    pub blob: Blob,
    pub keys: Arc<TestKeys>,
    pub manifest: Manifest,
    pub writer: WriterOptions,
    next_id: u128,
}

pub const BUCKET: u64 = 77;

impl World {
    pub fn new(block_size: usize) -> Self {
        let time = Arc::new(VirtualTime::new());
        let store = MemStore::new(time.clone(), 1);
        let blob = Blob::new(Arc::new(store.clone()), time.clone(), unlimited(), 1);
        World {
            time,
            store,
            blob,
            keys: Arc::new(TestKeys::new()),
            manifest: Manifest {
                bucket: BUCKET,
                ..Manifest::default()
            },
            writer: WriterOptions {
                block_size,
                index_partition: block_size,
                filter_keys: 16,
                boundary_len: 12,
                ..WriterOptions::default()
            },
            next_id: 1 << 100,
        }
    }

    pub fn run<F: Future>(&self, f: F) -> F::Output {
        block_on(&self.time, f)
    }

    /// Writes `rows` (any order) as one file and lists it.
    pub fn file(&mut self, level: u8, rows: &[Row], clip: &KeyRange) {
        self.file_with(level, rows, &[], clip);
    }

    pub fn file_with(
        &mut self,
        level: u8,
        rows: &[Row],
        tombs: &[RangeTombstone],
        clip: &KeyRange,
    ) {
        if rows.is_empty() && tombs.is_empty() {
            return;
        }
        self.next_id += 1;
        let keys: &dyn Keyring = &*self.keys;
        let mut sorted: Vec<&Row> = rows.iter().collect();
        sorted.sort_by_key(|r| (&r.0, Reverse(r.1)));
        let opts = self.writer.clone();
        let mut w = SstWriter::new(Vec::new(), opts, NoZones, self.next_id, keys).unwrap();
        for (key, ts, value) in sorted {
            w.add(EntryRef {
                key,
                ts: *ts,
                kind: if value.is_some() {
                    Kind::Put
                } else {
                    Kind::Delete
                },
                value: value.as_deref().unwrap_or(&[]),
            })
            .unwrap();
        }
        for t in tombs {
            w.add_tombstone(t.clone()).unwrap();
        }
        let (meta, bytes) = w.finish().unwrap();
        self.store
            .poke(&sst_key(BUCKET, meta.sst_id), Bytes::from(bytes));
        let seq = self.manifest.next_l0;
        self.manifest.next_l0 += 1;
        self.manifest.folded_through = self.manifest.folded_through.max(meta.max_ts);
        self.manifest
            .set
            .ssts
            .push(SstEntry::new(level, seq, clip, meta, keys).unwrap());
    }

    pub fn cache(&self) -> Cache {
        self.cache_of(3 << 20)
    }

    /// Room for every block of a benchmark's table.
    pub fn roomy_cache(&self) -> Cache {
        self.cache_of(192 << 20)
    }

    fn cache_of(&self, data: usize) -> Cache {
        let settings = CacheSettings {
            ram_data_bytes: data,
            ram_meta_bytes: 1 << 20,
            ram_shards: 1,
            pages: PageSettings {
                arena_bytes: data + (1 << 20),
                overflow_bytes: 64 << 20,
                span_bytes: 0,
                lock: PageLock::AllowUnlocked,
            },
            ..CacheSettings::default()
        };
        Cache::new(self.blob.clone(), None, &settings).unwrap()
    }

    /// The files listed now, through a cold cache.
    pub fn view(&self) -> Arc<View> {
        Arc::new(View::new(
            Arc::new(self.manifest.clone()),
            &self.cache(),
            self.keys.clone(),
        ))
    }

    /// Every request takes `ms`, so that rounds can be told by the clock.
    pub fn latency(&self, ms: u64) {
        let mut f = pscale_blob::Faults::NONE;
        f.latency = Duration::from_millis(ms);
        self.store.set_faults(f);
    }

    pub fn gets(&self) -> u64 {
        self.store.served(pscale_blob::Op::Get)
    }
}

/// Reads `cursor` to its end, at most `limit` rows.
pub async fn rows(cursor: &mut Cursor, limit: usize) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut out = Vec::new();
    while out.len() < limit {
        match cursor.advance().unwrap() {
            At::Row => {
                let (k, v) = cursor.row();
                out.push((k.to_vec(), v.to_vec()));
            }
            At::Fill => cursor.fill().await.unwrap(),
            At::End => break,
        }
    }
    out
}

/// [`rows`], but after each row it stepped to it takes those that follow in runs of at most `n`.
pub async fn rows_in_runs(cursor: &mut Cursor, limit: usize, n: usize) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut out = Vec::new();
    while out.len() < limit {
        match cursor.advance().unwrap() {
            At::Row => {
                let (k, v) = cursor.row();
                out.push((k.to_vec(), v.to_vec()));
                let end = (out.len() + n).min(limit);
                if out.len() < end {
                    let row = |k: RowKey<'_>, page: &Bytes, at: Range<usize>| {
                        out.push((k.to_vec(), page[at].to_vec()));
                        out.len() < end
                    };
                    cursor.run(None, row).unwrap();
                }
            }
            At::Fill => cursor.fill().await.unwrap(),
            At::End => break,
        }
    }
    out
}

/// The version of `key` a read at `s` sees: its timestamp and value.
pub fn at(history: &[Row], key: &[u8], s: u64) -> Option<(u64, Option<Vec<u8>>)> {
    let seen = history.iter().filter(|r| r.0 == key && r.1 <= s);
    seen.max_by_key(|r| r.1).map(|r| (r.1, r.2.clone()))
}

/// How long the simulated store has been at work.
pub fn elapsed(w: &World) -> std::time::Duration {
    use pscale_blob::Timer;
    std::time::Duration::from_nanos(w.time.now().as_nanos())
}

/// Blocks of an entry or two, and of many.
pub fn block() -> impl proptest::strategy::Strategy<Value = usize> {
    proptest::sample::select(vec![96, 4096])
}

/// Commits: `(db, table, k, value)` at timestamps 1, 2, ...
pub fn history() -> impl proptest::strategy::Strategy<Value = Vec<Row>> {
    use proptest::strategy::Strategy;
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
