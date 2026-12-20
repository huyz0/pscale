//! Benchmarks of the SST hot paths: seeking and iterating a cached 32 KiB block, a Ribbon
//! query, a warm point read, and building an SST. Allocation counts are asserted in
//! `tests/alloc.rs`.

use bytes::Bytes;
use criterion::{Criterion, Throughput, criterion_main};
use pscale_sst::block::{Block, BlockBuilder, TARGET_BLOCK};
use pscale_sst::codec::Codec;
use pscale_sst::read::MemObject;
use pscale_sst::ribbon::{self, Filter};
use pscale_sst::zone::NoZones;
use pscale_sst::{EntryRef, Kind, Sst, SstWriter, WriterOptions};
use std::hint::black_box;

/// 200-byte rows: a 16-byte key and a 170-byte value, as an OLTP row.
fn row(i: u32) -> (Vec<u8>, Vec<u8>) {
    let key = format!("t0001/{i:010}").into_bytes();
    let value: Vec<u8> = (0..170u32)
        .map(|j| (i.wrapping_mul(31).wrapping_add(j * 7) % 251) as u8)
        .collect();
    (key, value)
}

/// One full block of 200-byte rows and its keys.
fn block() -> (Vec<u8>, Vec<Vec<u8>>) {
    let mut b = BlockBuilder::new();
    let mut keys = Vec::new();
    for i in 0.. {
        let (k, v) = row(i);
        let e = EntryRef {
            key: &k,
            ts: 5,
            kind: Kind::Put,
            value: &v,
        };
        if b.size() + BlockBuilder::growth(&e) > TARGET_BLOCK {
            break;
        }
        b.add(&e);
        keys.push(k);
    }
    (b.finish().to_vec(), keys)
}

fn block_benches(c: &mut Criterion) {
    let (bytes, keys) = block();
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
    g.throughput(Throughput::Elements(keys.len() as u64));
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
    let f = Filter::parse(&out).unwrap();
    let probes: Vec<Vec<u8>> = (0..4096u32).map(|i| row(i * 33).0).collect();
    let mut g = c.benchmark_group("filter");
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
    let opts = WriterOptions {
        codec: Codec::Lz4,
        ..WriterOptions::default()
    };
    let mut w = SstWriter::new(Vec::new(), opts, NoZones).unwrap();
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
    let obj = MemObject(Bytes::from(bytes));
    let sst = Sst::new(&meta);
    let keys: Vec<Vec<u8>> = (0..4096u32)
        .map(|i| row(i.wrapping_mul(2_654_435_761) % n).0)
        .collect();
    let mut g = c.benchmark_group("read");
    g.throughput(Throughput::Elements(1));
    // Every section comes from memory but is checked and decompressed on each get, as on a
    // cache that keeps compressed bytes: the upper bound of a warm point read's CPU.
    g.bench_function("get_warm", |b| {
        let mut i = 0usize;
        b.iter(|| {
            i = (i + 1) & 4095;
            black_box(pollster::block_on(sst.get(&obj, black_box(&keys[i]), 9)).unwrap())
        });
    });
    g.finish();
}

fn write_benches(c: &mut Criterion) {
    let rows: Vec<_> = (0..(8 * 1024 * 1024 / 200)).map(row).collect();
    let mut g = c.benchmark_group("write");
    g.throughput(Throughput::Bytes(8 * 1024 * 1024));
    g.sample_size(10);
    g.bench_function("sst_8mib", |b| {
        b.iter(|| {
            let sink = Vec::with_capacity(9 * 1024 * 1024);
            let opts = WriterOptions {
                codec: Codec::Lz4,
                ..WriterOptions::default()
            };
            let mut w = SstWriter::new(sink, opts, NoZones).unwrap();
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
    g.finish();
}

/// Runs every benchmark of the crate.
pub fn benches() {
    let mut c = Criterion::default().configure_from_args();
    block_benches(&mut c);
    filter_benches(&mut c);
    read_benches(&mut c);
    write_benches(&mut c);
}

criterion_main!(benches);
