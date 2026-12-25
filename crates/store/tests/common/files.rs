//! An object store in memory behind a store, and folds small enough to happen all the time.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use pscale_blob::{
    Blob, BlobSettings, BudgetSettings, ClassLimits, MemStore, Op, TokioTimer, Transport,
};
use pscale_bucket::store::ObjectManifests;
use pscale_cache::{Cache, CacheSettings, PageLock, PageSettings};
use pscale_crypto::{Key, MacKey};
use pscale_fold::compact::{Options, Policy};
use pscale_fold::{Shared, Storage};
use pscale_sim::Entropy;
use pscale_sst::WriterOptions;
use pscale_sst::zone::NoZones;
use pscale_store::{FileSettings, Keys, Settings, Store};
use pscale_txn::Layout;

use super::common::{Disk, Seeded, Steps};

pub mod testkit {
    use pscale_sst as sst;
    include!("../../../sst/src/testkit.rs");
}
use testkit::TestKeys;

/// What outlives a store's process: its disk, its objects and its clock.
pub struct Cell {
    pub disk: Disk,
    pub objects: MemStore,
    pub clock: Steps,
    time: Arc<TokioTimer>,
    pub keys: Arc<TestKeys>,
    seed: Arc<AtomicU64>,
    pub fold: pscale_fold::Settings,
    pub layout: Layout,
    /// What a process's cache holds of blocks, and as much of what finds them.
    pub cache_bytes: usize,
    /// And of whole segments of search indexes.
    pub span_bytes: usize,
    /// A real endpoint, in place of `objects`.
    pub endpoint: Option<Arc<dyn Transport>>,
    /// The current process's client.
    pub blob: Option<Blob>,
    /// The cache of each process so far.
    pub caches: Vec<Cache>,
    /// Gives a node's process what else it has.
    pub equip: Option<Equip>,
}

pub type Equip = Arc<dyn Fn(&mut Shared<NoZones>) + Send + Sync>;

/// Files of a few blocks, merged at every second one.
pub fn eager() -> pscale_fold::Settings {
    let small = WriterOptions {
        block_size: 256,
        index_partition: 256,
        filter_keys: 16,
        ..WriterOptions::default()
    };
    pscale_fold::Settings {
        compact: Options {
            writer: small.clone(),
            target_bytes: 1 << 10,
            max_bytes: 2 << 10,
            ..Options::default()
        },
        flush: small,
        policy: Policy {
            l0_ratio_pct: 0,
            l0_files_max: 20,
            l0_merge_files: 2,
            l0_alike_pct: 300,
        },
        ..pscale_fold::Settings::default()
    }
}

/// A bucket is folded at every kilobyte.
pub fn small() -> Settings {
    Settings {
        txn: pscale_txn::Settings {
            fold_bytes: 1 << 10,
            ..pscale_txn::Settings::default()
        },
        ..Settings::default()
    }
}

impl Default for Cell {
    fn default() -> Self {
        let time = Arc::new(TokioTimer::new());
        Self {
            disk: Disk::default(),
            objects: MemStore::new(time.clone(), 1),
            clock: Steps::default(),
            time,
            keys: Arc::new(TestKeys::new()),
            seed: Arc::new(AtomicU64::new(1)),
            fold: eager(),
            layout: Layout::one(7),
            cache_bytes: 1 << 20,
            span_bytes: 0,
            endpoint: None,
            blob: None,
            caches: Vec::new(),
            equip: None,
        }
    }
}

impl Cell {
    /// Another node that begins with a copy of this one's disk, in the same object store.
    pub fn copied(&self) -> Cell {
        Cell {
            disk: self.disk.copied(),
            objects: self.objects.clone(),
            clock: self.clock.clone(),
            time: self.time.clone(),
            keys: self.keys.clone(),
            seed: self.seed.clone(),
            fold: self.fold.clone(),
            layout: self.layout.clone(),
            cache_bytes: self.cache_bytes,
            span_bytes: self.span_bytes,
            endpoint: self.endpoint.clone(),
            blob: None,
            caches: Vec::new(),
            equip: self.equip.clone(),
        }
    }

    /// What a process of the cell folds with: a cache of its own, cold.
    pub fn shared(&mut self, node: u64) -> Shared<NoZones> {
        let c = ClassLimits {
            peak_per_s: 1e9,
            sustained_per_s: 1e9,
        };
        let unlimited = BlobSettings {
            budget: BudgetSettings {
                put: c,
                get: c,
                ..BudgetSettings::default()
            },
            hedge: None,
            ..BlobSettings::default()
        };
        let store = self.endpoint.clone();
        let store = store.unwrap_or_else(|| Arc::new(self.objects.clone()));
        let blob = Blob::new(store, self.time.clone(), unlimited, node);
        let cache = CacheSettings {
            ram_data_bytes: self.cache_bytes,
            ram_meta_bytes: self.cache_bytes,
            ram_shards: 1,
            pages: PageSettings {
                arena_bytes: 2 * self.cache_bytes,
                overflow_bytes: 16 << 20,
                span_bytes: self.span_bytes,
                lock: PageLock::AllowUnlocked,
            },
            ..CacheSettings::default()
        };
        let cache = Cache::new(blob.clone(), None, &cache).unwrap();
        self.blob = Some(blob.clone());
        self.caches.push(cache.clone());
        let seed = self.seed.clone();
        let mut shared = Shared {
            manifests: Arc::new(ObjectManifests::new(blob.clone())),
            storage: Storage {
                blob,
                cache,
                keys: self.keys.clone(),
            },
            mac: MacKey::new(&Key::from_bytes([3; 32])).into(),
            node,
            settings: self.fold.clone(),
            zones: NoZones,
            random: Arc::new(move || {
                let mut e = Entropy::new(seed.fetch_add(1, Ordering::Relaxed));
                u128::from(e.next_u64()) << 64 | u128::from(e.next_u64())
            }),
            indexes: None,
        };
        if let Some(equip) = &self.equip {
            equip(&mut shared);
        }
        shared
    }

    /// Starts the process.
    pub fn open(&mut self, settings: Settings) -> Store {
        let files = FileSettings {
            shared: self.shared(1),
            layout: self.layout.clone(),
        };
        let seed = self.seed.fetch_add(1, Ordering::Relaxed);
        let keys = Keys::new(Seeded(Entropy::new(seed)));
        Store::open_with_files(self.disk.clone(), keys, self.clock.clone(), settings, files)
            .unwrap()
    }

    /// Requests that reached the object store so far: GET, PUT, DELETE, LIST.
    pub fn served(&self) -> [u64; 4] {
        [Op::Get, Op::Put, Op::Delete, Op::List].map(|op| self.objects.served(op))
    }
}
