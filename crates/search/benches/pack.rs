//! Writing a pack from a segment's files, and opening its blocks.

use criterion::{BatchSize, Criterion, Throughput, criterion_main};
use lucene_store::{DataOutput, Directory};
use pscale_blob::{Blob, BlobSettings, MemStore, VirtualTime, block_on};
use pscale_cache::{BlockDevice, Cache, CacheSettings, MemDevice, PageLock, PageSettings};
use pscale_search::open::open;
use pscale_search::pack::Opener;
use pscale_search::{Memory, PackDirectory, PackRef, PackWriter, Room};
use std::hint::black_box;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

#[path = "../tests/common/mod.rs"]
mod common;
use common::{TestKeys, borrowed, bytes};

/// A device in RAM that tells how long it was read.
struct Timed {
    device: MemDevice,
    reading: AtomicU64,
}

impl BlockDevice for Timed {
    fn size(&self) -> u64 {
        self.device.size()
    }

    fn read_at(&self, buf: &mut [u8], offset: u64) -> std::io::Result<()> {
        let start = Instant::now();
        let read = self.device.read_at(buf, offset);
        let nanos = start.elapsed().as_nanos() as u64;
        self.reading.fetch_add(nanos, Ordering::Relaxed);
        read
    }

    fn write_at(&self, data: &[u8], offset: u64) -> std::io::Result<()> {
        self.device.write_at(data, offset)
    }

    fn sync(&self) -> std::io::Result<()> {
        self.device.sync()
    }
}

/// The node's.
#[global_allocator]
static ALLOC: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

fn packs(c: &mut Criterion) {
    let keys = TestKeys::new();
    // As a segment of 50,000 rows of text and vectors is made up, in small.
    let sizes = [
        25 << 20,
        25 << 20,
        5 << 20,
        2 << 20,
        400 << 10,
        60 << 10,
        900,
        90,
    ];
    let files: Vec<(String, Vec<u8>)> = (0u64..)
        .zip(sizes)
        .map(|(i, n)| (format!("_0_{i}"), bytes(i, n)))
        .collect();
    let files = borrowed(&files);
    let name = PackRef { bucket: 1, id: 1 };
    let total: usize = files.iter().map(|f| f.1.len()).sum();

    let mut g = c.benchmark_group("pack");
    g.sample_size(20);
    g.throughput(Throughput::Bytes(total as u64));
    // The first pack of a node touches its memory for the first time, which can cost more than
    // sealing does; later ones reuse it.
    g.bench_function("write_first", |b| {
        b.iter(|| {
            let mut w = PackWriter::new(name, &keys, Vec::new());
            w.add(1, black_box(&files)).unwrap();
            w.finish()
        });
    });
    let mut buffer = Vec::new();
    g.bench_function("write", |b| {
        b.iter(|| {
            let mut w = PackWriter::new(name, &keys, std::mem::take(&mut buffer));
            w.add(1, black_box(&files)).unwrap();
            buffer = w.finish().unwrap().into_buffer().unwrap();
        });
    });
    let mut w = PackWriter::new(name, &keys, Vec::new());
    let at = w.add(1, &files).unwrap();
    let object = w.finish().unwrap().object;
    let opener = Opener::new(name, 1, at.key_version, &keys).unwrap();
    let mut plain = vec![0u8; at.region.len as usize];
    g.bench_function("open", |b| {
        b.iter_batched_ref(
            || object.to_vec(),
            |raw| {
                for b in at.region.blocks() {
                    let raw = &mut raw[b.offset as usize..][..b.len as usize];
                    let dst = &mut plain[b.at as usize..][..b.plain()];
                    opener.open(&b, raw, dst).unwrap();
                }
            },
            BatchSize::LargeInput,
        );
    });

    // The whole of it, but for the time in the device: with its reads, checks and locked memory.
    let time = VirtualTime::new();
    let store = MemStore::new(Arc::new(time.clone()), 3);
    store.poke(&name.key(), object);
    let settings = BlobSettings::default();
    let blob = Blob::new(Arc::new(store), Arc::new(time.clone()), settings, 9);
    let settings = CacheSettings {
        ram_data_bytes: 1 << 20,
        ram_meta_bytes: 1 << 20,
        pages: PageSettings {
            arena_bytes: 4 << 20,
            overflow_bytes: 0,
            span_bytes: 256 << 20,
            lock: PageLock::Required,
        },
        ..CacheSettings::default()
    };
    let device = Arc::new(Timed {
        device: MemDevice::new(256 << 20),
        reading: AtomicU64::new(0),
    });
    let cache = Cache::new(blob, Some(device.clone()), &settings).unwrap();
    let room = Room::new(&cache, 1, &Memory::new(1 << 30));
    let read = || block_on(&time, open(&cache, &keys, &room, &[at])).unwrap();
    read();
    g.bench_function("open_nvme", |b| {
        b.iter_custom(|n| {
            let mut spent = Duration::ZERO;
            device.reading.store(0, Ordering::Relaxed);
            for _ in 0..n {
                let start = Instant::now();
                let opened = read();
                spent += start.elapsed();
                drop(opened);
            }
            spent - Duration::from_nanos(device.reading.load(Ordering::Relaxed))
        });
    });
    assert_eq!(
        cache.stats().misses,
        8,
        "all but the first are on the device"
    );

    // As a seal or a merge writes its files.
    g.bench_function("files", |b| {
        b.iter(|| {
            let dir = PackDirectory::create(room.clone());
            for (name, body) in &files {
                let mut out = dir.create_output(name).unwrap();
                for some in body.chunks(1 << 20) {
                    out.write_bytes(some);
                }
                out.close().unwrap();
            }
            dir
        });
    });
    g.finish();
}

fn benches() {
    packs(&mut Criterion::default().configure_from_args());
}
criterion_main!(benches);
