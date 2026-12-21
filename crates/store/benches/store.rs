//! What the store adds around the engine: a read-only transaction of one point read, a one-row
//! commit on a disk that keeps nothing, and a scan chunk. Allocations per operation are asserted.
//! `PSCALE_STORE_LOOP=<read|commit|scan>:<n>` runs one of them n times and exits, for an
//! instruction count under callgrind.

use std::alloc::System;
use std::hint::black_box;
use std::io;
use std::ops::Bound::{Included, Unbounded};
use std::sync::atomic::{AtomicU64, Ordering};

use criterion::{Criterion, criterion_group, criterion_main};
use pscale_crypto::Key;
use pscale_crypto::module::ModuleAead;
use pscale_sim::{Clock, LogDisk, SimTime};
use pscale_store::{BoxedAead, Chunk, Keys, Limits, Settings, Store};
use pscale_txlog::Ciphers;
use pscale_txn::{BeginOptions, Isolation};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};
use tokio::runtime::{Builder, Runtime};

#[global_allocator]
static GLOBAL: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

const KEYS: u64 = 10_000;

struct Prod;

impl Ciphers for Prod {
    type Aead = BoxedAead;
    fn dek(&self, db: u64) -> Option<Key> {
        Some(Key::from_bytes([db as u8; 32]))
    }
    fn revoked(&self, _: u64) -> bool {
        false
    }
    fn aead(&mut self, key: &Key) -> BoxedAead {
        BoxedAead::new(ModuleAead::new(key))
    }
}

#[derive(Default)]
struct Steps(AtomicU64);

impl Clock for Steps {
    fn now(&self) -> SimTime {
        SimTime::from_nanos(self.0.fetch_add(1_000, Ordering::Relaxed))
    }
}

struct NullDisk;

impl LogDisk for NullDisk {
    fn list(&mut self) -> io::Result<Vec<u64>> {
        Ok(Vec::new())
    }
    fn create(&mut self, _: u64) -> io::Result<()> {
        Ok(())
    }
    fn write_at(&mut self, _: u64, _: u64, data: &[u8]) -> io::Result<()> {
        black_box(data);
        Ok(())
    }
    fn sync(&mut self, _: u64) -> io::Result<()> {
        Ok(())
    }
    fn read_all(&mut self, _: u64, _: &mut Vec<u8>) -> io::Result<()> {
        Ok(())
    }
    fn remove(&mut self, _: u64) -> io::Result<()> {
        Ok(())
    }
}

fn key(i: u64) -> [u8; 24] {
    let mut k = [0u8; 24];
    k[7] = 7;
    k[16..].copy_from_slice(&i.to_be_bytes());
    k
}

struct Bench {
    rt: Runtime,
    store: Store,
    i: u64,
    chunk: Chunk,
}

impl Bench {
    fn new() -> Self {
        let rt = Builder::new_multi_thread()
            .worker_threads(1)
            .enable_time()
            .build()
            .unwrap();
        let store = Store::open(
            NullDisk,
            Keys::new(Prod),
            Steps::default(),
            Settings::default(),
        )
        .unwrap();
        let load = store
            .begin(
                BeginOptions::new(Isolation::ReadCommitted),
                Limits::default(),
            )
            .unwrap();
        for i in 0..KEYS {
            load.write(&key(i), Some(&[1; 100])).unwrap();
        }
        rt.block_on(load.commit()).unwrap();
        Self {
            rt,
            store,
            i: 0,
            chunk: Chunk::new(),
        }
    }

    fn run(&mut self, what: &str) {
        self.i = (self.i + 7_919) % KEYS;
        let k = key(self.i);
        let t = self
            .store
            .begin(
                BeginOptions::new(Isolation::ReadCommitted),
                Limits::default(),
            )
            .unwrap();
        let chunk = &mut self.chunk;
        self.rt.block_on(async {
            match what {
                "commit" => t.write(&k, Some(&[2; 100])).unwrap(),
                "scan" => {
                    let view = t.view().unwrap();
                    chunk.restart();
                    t.scan(view, Included(&key(0)), Unbounded, chunk)
                        .await
                        .unwrap();
                    black_box(chunk.len());
                }
                _ => {
                    let view = t.view().unwrap();
                    let n = t.read(view, &k, |v| v.map_or(0, <[u8]>::len)).await;
                    black_box(n.unwrap());
                }
            }
            t.commit().await.unwrap();
        });
    }
}

fn bench(c: &mut Criterion) {
    let mut b = Bench::new();
    if let Ok(spec) = std::env::var("PSCALE_STORE_LOOP") {
        let (what, n) = spec.split_once(':').expect("<what>:<n>");
        for _ in 0..n.parse::<u64>().expect("a count") {
            b.run(what);
        }
        std::process::exit(0);
    }
    // A read: the session's waker and the two map nodes of its transaction.
    for (what, budget) in [("read", 6), ("scan", 6), ("commit", 40)] {
        for _ in 0..100 {
            b.run(what);
        }
        let region = Region::new(GLOBAL);
        for _ in 0..1_000 {
            b.run(what);
        }
        let n = region.change().allocations;
        assert!(
            n <= budget * 1_000,
            "{what}: {}.{:03} allocations, budget {budget}",
            n / 1_000,
            n % 1_000
        );
        c.bench_function(&format!("store/{what}"), |x| x.iter(|| b.run(what)));
    }
}

criterion_group!(benches, bench);
criterion_main!(benches);
