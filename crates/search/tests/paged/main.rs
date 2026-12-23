//! Segments whose files are read a page at a time, with real faults, on a runtime with a thread of its own.

#![cfg(target_os = "linux")]

#[path = "../common/mod.rs"]
mod common;
mod files;
mod lucene;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{Files, TestKeys, borrowed};
use futures_util::future::BoxFuture;
use lucene_store::Directory;
use pscale_blob::{Blob, BlobSettings, Faults, MemStore, Op, TokioTimer};
use pscale_cache::{Cache, CacheSettings, MemDevice, NvmeSettings, PageLock, PageSettings};
use pscale_search::open::open_paged;
use pscale_search::pack::Placed;
use pscale_search::{
    Limits, Memory, PackDirectory, PackRef, PackWriter, Pages, Result, Room, Tasks,
};
use tokio::runtime::{Builder, Handle, Runtime};

const NAME: PackRef = PackRef {
    bucket: 7,
    id: 1 << 100,
};
const PAGE: usize = pscale_pager::PAGE;

struct Rig {
    runtime: Runtime,
    store: MemStore,
    cache: Cache,
    keys: TestKeys,
}

fn cache(store: &MemStore, device: &MemDevice, pages: PageSettings) -> Cache {
    let time = Arc::new(TokioTimer::new());
    let blob = Blob::new(Arc::new(store.clone()), time, BlobSettings::default(), 9);
    let settings = CacheSettings {
        ram_data_bytes: 1 << 16,
        ram_meta_bytes: 1 << 16,
        ram_shards: 1,
        nvme: NvmeSettings {
            region_bytes: 16 << 20,
            flush_bytes: 1 << 20,
        },
        warm_share: 0.5,
        pages,
    };
    Cache::new(blob, Some(Arc::new(device.clone())), &settings).unwrap()
}

fn rig() -> Rig {
    rig_with(PageLock::AllowUnlocked, 512 << 20)
}

/// With `span_bytes` of memory for what is read whole, and for heads.
fn rig_with(lock: PageLock, span_bytes: usize) -> Rig {
    let mut runtime = Builder::new_multi_thread();
    let runtime = runtime.worker_threads(1).enable_time().build().unwrap();
    let entered = runtime.enter();
    let store = MemStore::new(Arc::new(TokioTimer::new()), 3);
    let device = MemDevice::new(256 << 20);
    let pages = PageSettings {
        arena_bytes: 1 << 18,
        overflow_bytes: 0,
        span_bytes,
        lock,
    };
    let cache = cache(&store, &device, pages);
    drop(entered);
    Rig {
        runtime,
        store,
        cache,
        keys: TestKeys::new(),
    }
}

struct OnRuntime(Handle);

impl Tasks for OnRuntime {
    fn run(&self, task: BoxFuture<'static, ()>) {
        self.0.spawn(task);
    }
}

/// Keeps what it should run.
#[derive(Default)]
struct Kept(Mutex<Vec<BoxFuture<'static, ()>>>);

impl Tasks for Kept {
    fn run(&self, task: BoxFuture<'static, ()>) {
        self.0.lock().unwrap().push(task);
    }
}

fn limits(pages: usize) -> Limits {
    Limits {
        bytes: pages * PAGE,
        wait: Duration::from_secs(30),
        retry: Duration::ZERO,
    }
}

impl Rig {
    fn room(&self, db: u64, bytes: usize) -> Room {
        Room::new(&self.cache, db, &Memory::new(bytes))
    }

    /// The pages of `db`, whose budget is `pages` of them.
    fn pages(&self, db: u64, pages: usize) -> Pages {
        let tasks = Arc::new(OnRuntime(self.runtime.handle().clone()));
        let room = self.room(db, 1 << 30);
        let pages = Pages::new(&self.cache, &room, tasks, limits(pages));
        pages.unwrap().expect("a kernel with userfaultfd")
    }

    /// Puts a pack with a segment of each of `segments`, those with more than `whole_max`
    /// bytes read by pages.
    fn put(&self, whole_max: u64, segments: &[(u64, &Files)]) -> Vec<Placed> {
        let w = PackWriter::new(NAME, &self.keys, Vec::new());
        let mut w = w.with_whole_max(whole_max);
        let add = |(db, files): &(u64, &Files)| w.add(*db, &borrowed(files)).unwrap();
        let placed = segments.iter().map(add).collect();
        let pack = w.finish().unwrap();
        self.runtime.block_on(pack.put(self.cache.blob())).unwrap();
        placed
    }

    fn open(&self, pages: &Pages, of: &[Placed]) -> Result<Vec<PackDirectory>> {
        let open = open_paged(&self.cache, &self.keys, pages, of);
        self.runtime.block_on(open)
    }

    fn gets(&self) -> u64 {
        self.store.served(Op::Get)
    }

    /// Changes a bit of the pack that is in the store.
    fn damage(&self, at: u64) {
        let mut object = self.store.peek(&NAME.key()).unwrap().to_vec();
        object[at as usize] ^= 1;
        self.store.poke(&NAME.key(), object.into());
    }
}

fn read(dir: &PackDirectory, name: &str) -> Vec<u8> {
    dir.open(name).unwrap().to_vec()
}
