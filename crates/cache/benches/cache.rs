//! The cache's hit paths: time and allocations per 32 KiB read.
//!
//! - `ram_hit_32k`: a RAM hit through `CachedObject::read_range`, the path a warm point read
//!   takes for every block; compared against a Postgres shared-buffer hit.
//! - `nvme_hit_32k`: an NVMe hit on a real file (`FileDevice`; the OS page cache serves it on
//!   this machine, so it measures the cache's own cost: lookup, read, CRC32C, key check).

use std::sync::Arc;

use bytes::Bytes;
use pscale_blob::{Blob, BlobError, BlobSettings, MemStore, ObjectKey, VirtualTime, block_on};
use pscale_cache::{Cache, CacheClass, CacheSettings, CachedObject, FileDevice, NvmeSettings};

#[global_allocator]
static ALLOC: divan::AllocProfiler = divan::AllocProfiler::system();

const BLOCK: u32 = 32 << 10;
const BLOCKS: u64 = 64;

fn main() {
    divan::main();
}

fn setup(ram: usize, dir: &tempfile::TempDir) -> (VirtualTime, CachedObject) {
    let time = VirtualTime::new();
    let store = MemStore::new(Arc::new(time.clone()), 1);
    let key = ObjectKey::new("c1/b1/sst/0001").unwrap();
    store.poke(
        &key,
        Bytes::from(vec![7u8; (BLOCKS * u64::from(BLOCK)) as usize]),
    );
    let blob = Blob::new(
        Arc::new(store),
        Arc::new(time.clone()),
        BlobSettings::default(),
        1,
    );
    let dev = FileDevice::open(&dir.path().join("cache.dev"), 64 << 20).unwrap();
    let settings = CacheSettings {
        ram_data_bytes: ram,
        ram_meta_bytes: 0,
        ram_shards: 1,
        nvme: NvmeSettings {
            region_bytes: 8 << 20,
            flush_bytes: 1 << 20,
        },
        warm_share: 0.5,
    };
    let cache = Cache::new(blob, Some(Arc::new(dev)), &settings);
    let o = cache.object(key, None, CacheClass::Data);
    for i in 0..BLOCKS {
        block_on(&time, o.read_range(i * u64::from(BLOCK), BLOCK)).unwrap();
    }
    cache.shutdown();
    (time, o)
}

#[divan::bench]
fn ram_hit_32k(bencher: divan::Bencher) {
    let dir = tempfile::tempdir().unwrap();
    let (time, o) = setup(64 << 20, &dir);
    let mut i = 0u64;
    bencher.bench_local(|| {
        i = (i + 1) % BLOCKS;
        block_on(&time, o.read_range(i * u64::from(BLOCK), BLOCK)).unwrap()
    });
}

#[divan::bench]
fn nvme_hit_32k(bencher: divan::Bencher) {
    let dir = tempfile::tempdir().unwrap();
    let (time, o) = setup(0, &dir);
    let mut i = 0u64;
    bencher.bench_local(|| {
        i = (i + 1) % BLOCKS;
        block_on(&time, o.read_range(i * u64::from(BLOCK), BLOCK)).unwrap()
    });
}

/// A decoded RAM hit: what the SST reader pays per block once decoded entries are warm. The
/// decode below runs only while warming; the measured loop never calls it.
#[divan::bench]
fn decoded_ram_hit_32k(bencher: divan::Bencher) {
    let dir = tempfile::tempdir().unwrap();
    let (time, o) = setup(64 << 20, &dir);
    let decode = |raw: Bytes| -> Result<Bytes, BlobError> { Ok(raw) };
    for i in 0..BLOCKS {
        block_on(&time, o.read_decoded(i * u64::from(BLOCK), BLOCK, &decode)).unwrap();
    }
    let mut i = 0u64;
    bencher.bench_local(|| {
        i = (i + 1) % BLOCKS;
        block_on(&time, o.read_decoded(i * u64::from(BLOCK), BLOCK, &decode)).unwrap()
    });
}
