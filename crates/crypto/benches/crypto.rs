//! Sealing and opening one 32 KiB SST block, and SHA-256 over a stream in
//! 1 MiB updates. Reports throughput (criterion) and fails on any heap allocation per operation.

use std::alloc::System;
use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use pscale_crypto::{Aead, Key, Nonce, Sha256, TAG_LEN, sst_key};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

const BLOCK: usize = 32 * 1024;
const MIB: usize = 1024 * 1024;

fn allocations(label: &str, mut f: impl FnMut()) {
    f();
    let region = Region::new(GLOBAL);
    for _ in 0..100 {
        f();
    }
    // The budget is 0 allocations per operation: the bench fails rather than
    // reports a regression nobody reads.
    let n = region.change().allocations;
    assert_eq!(n, 0, "{label}: {n} heap allocations over 100 operations");
}

fn aead(c: &mut Criterion) {
    let aead = Aead::new(&sst_key(&Key::from_bytes([9; 32]), 1));
    let aad = [7u8; 40];
    let mut block = vec![0x5Au8; BLOCK];
    let mut sealed = vec![0x5Au8; BLOCK + TAG_LEN];
    let tag = aead
        .seal(Nonce::from_counter(0), &aad, &mut sealed[..BLOCK])
        .unwrap();
    sealed[BLOCK..].copy_from_slice(&tag);
    let mut work = sealed.clone();

    let mut g = c.benchmark_group("aes256gcm_32k");
    g.throughput(Throughput::Bytes(BLOCK as u64));
    g.bench_function("seal", |b| {
        b.iter(|| black_box(aead.seal(Nonce::from_counter(0), &aad, &mut block).unwrap()))
    });
    g.bench_function("open", |b| {
        b.iter(|| {
            work.copy_from_slice(&sealed);
            black_box(
                aead.open(Nonce::from_counter(0), &aad, &mut work)
                    .unwrap()
                    .len(),
            )
        })
    });
    g.finish();
    allocations("seal 32 KiB", || {
        black_box(aead.seal(Nonce::from_counter(0), &aad, &mut block).unwrap());
    });
    allocations("open 32 KiB", || {
        work.copy_from_slice(&sealed);
        black_box(
            aead.open(Nonce::from_counter(0), &aad, &mut work)
                .unwrap()
                .len(),
        );
    });
}

fn digest(c: &mut Criterion) {
    let chunk = vec![0xA5u8; MIB];
    let mut g = c.benchmark_group("sha256");
    g.throughput(Throughput::Bytes(MIB as u64));
    let mut s = Sha256::new();
    g.bench_function("update_1mib", |b| b.iter(|| s.update(black_box(&chunk))));
    g.finish();
    let mut s = Sha256::new();
    allocations("sha256 update 1 MiB", || s.update(black_box(&chunk)));
}

criterion_group!(benches, aead, digest);
criterion_main!(benches);
