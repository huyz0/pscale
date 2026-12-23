//! Benchmarks of the SST hot paths: seeking and iterating a cached 32 KiB block, a Ribbon
//! query, point reads with sections decoded on each get, already decoded, hits in
//! `pscale-cache`'s managed pages and zstd misses through it, zstd decoding of a block, opening one sealed
//! block, and building an SST. Allocation counts are asserted in `tests/alloc.rs`.

use bytes::Bytes;
use criterion::{Criterion, Throughput, criterion_main};
use pscale_sst::block::{Block, BlockBuilder, TARGET_BLOCK, fill, room};
use pscale_sst::codec::Codec;
use pscale_sst::crypt::{Place, SectionKind, open_section, seal_section};
use pscale_sst::entry::cmp_key;
use pscale_sst::read::MemObject;
use pscale_sst::ribbon::{self, Filter};
use pscale_sst::scan::{Scan, ScanSpec};
use pscale_sst::source::Memo;
use pscale_sst::zone::NoZones;
use pscale_sst::{EntryRef, KeyRange, Keyring, Kind, Sst, SstWriter, Uncached, WriterOptions};

mod testkit {
    use pscale_sst as sst;
    include!("../src/testkit.rs");
}
use testkit::TestKeys;

const SST_ID: u128 = 0x5157;
const DB: u64 = 1;
use pscale_blob::{Blob, BlobSettings, MemStore, ObjectKey, VirtualTime, block_on};
use pscale_cache::{Cache, CacheClass, CacheSettings, CachedObject, PageLock, PageSettings};
use std::hint::black_box;
use std::sync::Arc;

/// 200-byte rows: a 16-byte key and a 170-byte value, as an OLTP row.
fn row(i: u32) -> (Vec<u8>, Vec<u8>) {
    let mut key = DB.to_be_bytes().to_vec();
    key.extend_from_slice(format!("t1/{i:010}").as_bytes());
    let value: Vec<u8> = (0..170u32)
        .map(|j| (i.wrapping_mul(31).wrapping_add(j * 7) % 251) as u8)
        .collect();
    (key, value)
}

/// One full block of 200-byte rows and its keys.
fn block() -> (Vec<u8>, Vec<Vec<u8>>) {
    let mut b = BlockBuilder::limited(TARGET_BLOCK);
    let mut keys = Vec::new();
    for i in 0.. {
        let (k, v) = row(i);
        let e = EntryRef {
            key: &k,
            ts: 5,
            kind: Kind::Put,
            value: &v,
        };
        if !b.fits(&e) {
            break;
        }
        b.add(&e);
        keys.push(k);
    }
    (b.finish().to_vec(), keys)
}

/// The page of a block as it is stored.
fn page(stored: &[u8]) -> Vec<u8> {
    let mut page = stored.to_vec();
    page.resize(stored.len() + room(stored), 0);
    fill(&mut page, stored.len()).unwrap();
    page
}

fn block_benches(c: &mut Criterion) {
    let (stored, keys) = block();
    let bytes = page(&stored);
    let mut g = c.benchmark_group("block");
    g.throughput(Throughput::Elements(1));
    g.bench_function("seek_32k", |b| {
        let mut it = Block::parse(&bytes).unwrap().iter();
        let mut i = 0usize;
        b.iter(|| {
            i = (i + 37) % keys.len();
            black_box(it.seek(black_box(&keys[i]), 9).unwrap());
        });
    });
    g.bench_function("find_32k", |b| {
        let mut i = 0usize;
        b.iter(|| {
            i = (i + 37) % keys.len();
            black_box(Block::parse(&bytes).unwrap().find(black_box(&keys[i]), 9)).unwrap();
        });
    });
    // Keys of a row and of an index entry, alike but for the end.
    for len in [20, 33] {
        let of = |i: u32| {
            let mut k = vec![7u8; len];
            k[len - 4..].copy_from_slice(&i.to_be_bytes());
            k
        };
        let some: Vec<_> = (0..64).map(|i| of(i * 7_919 % 64)).collect();
        g.bench_function(format!("cmp_key_{len}"), |b| {
            let mut i = 0usize;
            b.iter(|| {
                i = (i + 1) % 64;
                cmp_key(black_box(&some[i]), black_box(&some[i ^ 1]))
            });
        });
    }
    g.throughput(Throughput::Elements(keys.len() as u64));
    g.bench_function("fill_32k", |b| {
        let mut page = bytes.clone();
        let trailer = stored.len() - 8;
        b.iter(|| {
            // The table lies over the stored trailer.
            page[trailer..stored.len()].copy_from_slice(&stored[trailer..]);
            fill(black_box(&mut page), stored.len()).unwrap();
        });
    });
    g.bench_function("iter_32k", |b| {
        let mut key = Vec::with_capacity(64);
        b.iter(|| {
            let mut it = Block::parse(black_box(&bytes))
                .unwrap()
                .iter_with(std::mem::take(&mut key));
            let mut n = 0u64;
            while it.advance().unwrap() {
                n += it.entry().value.len() as u64;
            }
            key = it.into_key_buffer();
            black_box(n)
        });
    });
    g.finish();
}

fn filter_benches(c: &mut Criterion) {
    let mut s = ribbon::Scratch::default();
    s.hashes
        .extend((0..65_536u32).map(|i| ribbon::key_hash(&row(i).0)));
    let mut out = Vec::new();
    ribbon::build(&mut s, &mut out);
    let probes: Vec<Vec<u8>> = (0..4096u32).map(|i| row(i * 33).0).collect();
    let mut g = c.benchmark_group("filter");
    g.throughput(Throughput::Elements(s.hashes.len() as u64));
    g.bench_function("ribbon_build_64k", |b| {
        b.iter(|| {
            out.clear();
            ribbon::build(&mut s, &mut out);
            black_box(out.len())
        });
    });
    let f = Filter::parse(&out).unwrap();
    g.throughput(Throughput::Elements(1));
    g.bench_function("ribbon_query", |b| {
        let mut i = 0usize;
        b.iter(|| {
            i = (i + 1) & 4095;
            black_box(f.may_contain(ribbon::key_hash(black_box(&probes[i]))))
        });
    });
    g.finish();
}

fn read_benches(c: &mut Criterion) {
    let ring = TestKeys::new();
    let opts = WriterOptions {
        codec: Codec::Lz4,
        ..WriterOptions::default()
    };
    let mut w = SstWriter::new(Vec::new(), opts, NoZones, SST_ID, &ring).unwrap();
    let n = 300_000u32;
    for i in 0..n {
        let (k, v) = row(i);
        w.add(EntryRef {
            key: &k,
            ts: 5,
            kind: Kind::Put,
            value: &v,
        })
        .unwrap();
    }
    let (meta, bytes) = w.finish().unwrap();
    let obj = Uncached(MemObject(Bytes::from(bytes)));
    let sst = Sst::new(&meta, &ring);
    let keys: Vec<Vec<u8>> = (0..4096u32)
        .map(|i| row(i.wrapping_mul(2_654_435_761) % n).0)
        .collect();
    let mut g = c.benchmark_group("read");
    g.throughput(Throughput::Elements(1));
    // Every section comes from memory but is checked, opened and decompressed on each get, as
    // on a cache that keeps only sealed bytes: the upper bound of a warm point read's CPU.
    g.bench_function("get_warm", |b| {
        let mut i = 0usize;
        b.iter(|| {
            i = (i + 1) & 4095;
            black_box(pollster::block_on(sst.get(&obj, black_box(&keys[i]), 9)).unwrap())
        });
    });
    // Every section already decoded, as on a managed-page hit (AC-39: at most 2.45 µs).
    let memo = Memo::new(Uncached(MemObject(obj.0.0.clone())));
    for k in &keys {
        pollster::block_on(sst.get(&memo, k, 9)).unwrap();
    }
    g.bench_function("get_decoded", |b| {
        let mut i = 0usize;
        b.iter(|| {
            i = (i + 1) & 4095;
            black_box(pollster::block_on(sst.get(&memo, black_box(&keys[i]), 9)).unwrap())
        });
    });
    // Every section a hit in pscale-cache's managed pages: the production warm read (AC-32).
    let cached = cached_object(&obj.0.0);
    for k in &keys {
        block_on(&cached.0, sst.get(&cached.1, k, 9)).unwrap();
    }
    g.bench_function("get_cached", |b| {
        let mut i = 0usize;
        b.iter(|| {
            i = (i + 1) & 4095;
            black_box(block_on(&cached.0, sst.get(&cached.1, black_box(&keys[i]), 9)).unwrap())
        });
    });
    // A scan that opens every block, as on a cache that has none: what a table no scan reads costs.
    g.throughput(Throughput::Elements(20_000));
    g.bench_function("scan_cold", |b| {
        let spec = ScanSpec::new(KeyRange::new(&row(0).0, &row(20_000).0), 9);
        b.iter(|| {
            pollster::block_on(async {
                let mut s = Scan::plan(&sst, &obj, &spec).await.unwrap();
                while let Some(blocks) = s.next_round(&sst, &obj).await.unwrap() {
                    black_box(&blocks);
                }
            })
        });
    });
    // One sealed 32 KiB LZ4 block opened: CRC, AEAD, LZ4 and its table, as on a miss (AC-39: at
    // most 25 µs).
    let (block, _) = block();
    let place = Place {
        sst_id: SST_ID,
        db_id: DB,
        key_version: 1,
        kind: SectionKind::Block,
        offset: 16,
    };
    let cipher = ring.sst_cipher(DB, 1, SST_ID).unwrap();
    let mut sealed = Vec::new();
    seal_section(
        &mut sealed,
        &block,
        Codec::Lz4,
        &mut pscale_sst::codec::Scratch::default(),
        &*cipher,
        &place,
        None,
    )
    .unwrap();
    g.throughput(Throughput::Bytes(block.len() as u64));
    g.bench_function("open_sealed_32k", |b| {
        b.iter(|| {
            let mut page = open_section(black_box(&sealed), 1 << 20, &*cipher, &place).unwrap();
            let stored = page.len();
            page.resize(stored + room(&page), 0);
            fill(&mut page, stored).unwrap();
            black_box(page)
        });
    });
    g.finish();
    cold_benches(c, &ring, &keys);
}

/// A point read whose data block misses the cache every time: its zstd block is fetched,
/// opened and decompressed into managed pages (the cold read), with index and filter warm.
fn cold_benches(c: &mut Criterion, ring: &TestKeys, keys: &[Vec<u8>]) {
    let opts = WriterOptions {
        codec: Codec::Zstd,
        ..WriterOptions::default()
    };
    let mut w = SstWriter::new(Vec::new(), opts, NoZones, SST_ID, ring).unwrap();
    for i in 0..300_000u32 {
        let (k, v) = row(i);
        w.add(EntryRef {
            key: &k,
            ts: 5,
            kind: Kind::Put,
            value: &v,
        })
        .unwrap();
    }
    let (meta, bytes) = w.finish().unwrap();
    let sst = Sst::new(&meta, ring);
    // RAM for one data block: each get's block is evicted before its key comes round again.
    let cold = cached_object_with(&Bytes::from(bytes), 48 << 10);
    let mut g = c.benchmark_group("read");
    g.throughput(Throughput::Elements(1));
    g.bench_function("get_cold_zstd", |b| {
        let mut i = 0usize;
        b.iter(|| {
            i = (i + 1) & 4095;
            black_box(block_on(&cold.0, sst.get(&cold.1, black_box(&keys[i]), 9)).unwrap())
        });
    });
    g.finish();
}

/// The SST in a `MemStore` behind a cache whose pages hold every section it is asked for.
fn cached_object(bytes: &Bytes) -> (VirtualTime, CachedObject) {
    cached_object_with(bytes, 256 << 20)
}

/// The SST in a `MemStore` behind a cache with `ram_data_bytes` of RAM for data blocks.
fn cached_object_with(bytes: &Bytes, ram_data_bytes: usize) -> (VirtualTime, CachedObject) {
    let time = VirtualTime::new();
    let store = MemStore::new(Arc::new(time.clone()), 3);
    let name = ObjectKey::new("c1/b1/sst/0001").unwrap();
    store.poke(&name, bytes.clone());
    let blob = Blob::new(
        Arc::new(store),
        Arc::new(time.clone()),
        BlobSettings::default(),
        9,
    );
    let settings = CacheSettings {
        ram_data_bytes,
        ram_meta_bytes: 128 << 20,
        ram_shards: 64,
        pages: PageSettings {
            arena_bytes: 512 << 20,
            overflow_bytes: 64 << 20,
            span_bytes: 0,
            lock: PageLock::AllowUnlocked,
        },
        ..CacheSettings::default()
    };
    let cache = Cache::new(blob, None, &settings).unwrap();
    let obj = cache.object(name, Some(bytes.len() as u64), CacheClass::Data);
    (time, obj)
}

fn write_benches(c: &mut Criterion) {
    let ring = TestKeys::new();
    let rows: Vec<_> = (0..(8 * 1024 * 1024 / 200)).map(row).collect();
    let mut g = c.benchmark_group("write");
    g.throughput(Throughput::Bytes(8 * 1024 * 1024));
    g.sample_size(10);
    for (name, codec) in [("sst_8mib", Codec::Lz4), ("sst_8mib_zstd", Codec::Zstd)] {
        g.bench_function(name, |b| {
            b.iter(|| {
                let sink = Vec::with_capacity(9 * 1024 * 1024);
                let opts = WriterOptions {
                    codec,
                    ..WriterOptions::default()
                };
                let mut w = SstWriter::new(sink, opts, NoZones, SST_ID, &ring).unwrap();
                for (k, v) in &rows {
                    w.add(EntryRef {
                        key: k,
                        ts: 5,
                        kind: Kind::Put,
                        value: v,
                    })
                    .unwrap();
                }
                black_box(w.finish().unwrap().0.object_len)
            });
        });
    }
    g.finish();
}

/// zstd decode of one 32 KiB block of rows: on a static context in a workspace the caller
/// owns (OQ-54), with that workspace zeroed after each decode as managed pages are, and on the
/// library's heap context, created per call as the reader did before.
fn codec_benches(c: &mut Criterion) {
    let (bytes, _) = block();
    let frame = zstd::bulk::compress(&bytes, 3).unwrap();
    let mut dst = vec![0u8; bytes.len()];
    let mut work = vec![0u8; pscale_sst::static_zstd::workspace_len()];
    let mut g = c.benchmark_group("codec");
    g.throughput(Throughput::Bytes(bytes.len() as u64));
    g.bench_function("zstd_decode_32k", |b| {
        b.iter(|| {
            pscale_sst::static_zstd::decompress(black_box(&frame), &mut dst, &mut work).unwrap();
            black_box(dst[0])
        });
    });
    g.bench_function("zstd_decode_32k_zeroed", |b| {
        b.iter(|| {
            pscale_sst::static_zstd::decompress(black_box(&frame), &mut dst, &mut work).unwrap();
            pscale_cache::wipe(&mut work);
            black_box(dst[0])
        });
    });
    let mut kept = pscale_sst::static_zstd::HeapDecoder::new().unwrap();
    g.bench_function("zstd_decode_32k_kept", |b| {
        b.iter(|| {
            kept.decompress(black_box(&frame), &mut dst).unwrap();
            black_box(dst[0])
        });
    });
    g.bench_function("zstd_decode_32k_heap", |b| {
        b.iter(|| {
            zstd::bulk::decompress_to_buffer(black_box(&frame), &mut dst[..]).unwrap();
            black_box(dst[0])
        });
    });
    g.finish();
}

/// Runs every benchmark of the crate.
pub fn benches() {
    let mut c = Criterion::default().configure_from_args();
    block_benches(&mut c);
    codec_benches(&mut c);
    filter_benches(&mut c);
    read_benches(&mut c);
    write_benches(&mut c);
}

criterion_main!(benches);
