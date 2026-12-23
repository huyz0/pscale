//! What an instance has beside its indexes: a cache, and a thread that fetches pages.

use std::sync::{Arc, Mutex, mpsc};
use std::thread;

use futures_util::future::BoxFuture;
use pscale_blob::{Blob, BlobSettings, MemStore, VirtualTime, block_on};
use pscale_cache::{Cache, CacheSettings, MemDevice, NvmeSettings, PageLock, PageSettings};
use pscale_search::Tasks;

pub fn cache(time: &VirtualTime, store: &MemStore, seed: u64, device: usize) -> Cache {
    let settings = BlobSettings::default();
    let blob = Blob::new(
        Arc::new(store.clone()),
        Arc::new(time.clone()),
        settings,
        seed,
    );
    let settings = CacheSettings {
        ram_data_bytes: 1 << 16,
        ram_meta_bytes: 1 << 16,
        ram_shards: 1,
        nvme: NvmeSettings {
            region_bytes: device as u64 / 8,
            flush_bytes: 1 << 16,
        },
        warm_share: 0.5,
        pages: PageSettings {
            arena_bytes: 1 << 18,
            overflow_bytes: 0,
            span_bytes: 256 << 20,
            lock: PageLock::AllowUnlocked,
        },
    };
    let device = MemDevice::new(device);
    Cache::new(blob, Some(Arc::new(device)), &settings).unwrap()
}

/// Fetches pages on a thread of its own, since whoever searches waits for them.
pub struct Fetcher(Mutex<mpsc::Sender<BoxFuture<'static, ()>>>);

impl Fetcher {
    pub fn new(time: &VirtualTime) -> Self {
        let (send, receive) = mpsc::channel();
        let time = time.clone();
        thread::spawn(move || receive.into_iter().for_each(|task| block_on(&time, task)));
        Fetcher(Mutex::new(send))
    }
}

impl Tasks for Fetcher {
    fn run(&self, task: BoxFuture<'static, ()>) {
        self.0.lock().unwrap().send(task).unwrap();
    }
}
