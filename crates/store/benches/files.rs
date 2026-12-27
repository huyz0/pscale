//! Statements over rows that are in files, warm, as a transaction runs them (AC-139): a point
//! read, one of an absent key and a scan, alone and with one row in 50 changed in memory since, and the
//! first row, with deleted ones before it or without (AC-604).
//! Allocations per operation are asserted. `scripts/storage-vs-pg.sh` runs the same reads on
//! Postgres 17. `PSCALE_FILES_LOOP=<get|absent|scan|overlay>:<n>` runs one of them n times and
//! exits, for a profile.

use std::alloc::System;
use std::hint::black_box;
use std::ops::Bound::{Excluded, Included};
use std::time::Duration;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use pscale_store::{Chunk, Limits, Settings, Store, Txn};
use pscale_txn::{BeginOptions, Isolation, View};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};
use tokio::runtime::{Builder, Runtime};

#[path = "../tests/common/files.rs"]
#[allow(dead_code)]
mod cell;
#[path = "../tests/common/mod.rs"]
mod common;
use cell::Cell;
use common::DB;

#[global_allocator]
static GLOBAL: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

const ROWS: u32 = 200_000;
const GETS: usize = 1_000;

fn key(k: u32) -> [u8; 16] {
    let mut key = [0; 16];
    key[..8].copy_from_slice(&DB.to_be_bytes());
    key[11] = 1;
    key[12..].copy_from_slice(&k.to_be_bytes());
    key
}

/// Every even key has a row of 100 bytes.
fn load(rt: &Runtime, s: &Store, step: usize) {
    for from in (0..ROWS).step_by(20_000) {
        let o = BeginOptions::new(Isolation::ReadCommitted);
        let t = s.begin(o, Limits::default()).unwrap();
        for k in (from..from + 20_000).step_by(step) {
            let mut v = [b' '; 100];
            v[..4].copy_from_slice(&k.to_be_bytes());
            t.write(&key(k * 2), Some(&v)).unwrap();
        }
        rt.block_on(t.commit()).unwrap();
    }
}

/// Deletes all rows but the last hundred.
fn take(rt: &Runtime, s: &Store) {
    for from in (0..ROWS).step_by(20_000) {
        let o = BeginOptions::new(Isolation::ReadCommitted);
        let t = s.begin(o, Limits::default()).unwrap();
        for k in from..(from + 20_000).min(ROWS - 100) {
            t.write(&key(k * 2), None).unwrap();
        }
        rt.block_on(t.commit()).unwrap();
    }
}

struct Bench {
    rt: Runtime,
    t: Txn,
    view: View,
    chunk: Chunk,
    k: u32,
    _store: Store,
}

impl Bench {
    fn new(what: &str) -> Self {
        let rt = Builder::new_multi_thread()
            .worker_threads(1)
            .enable_time()
            .build()
            .unwrap();
        let mut cell = Cell::default();
        cell.fold = pscale_fold::Settings::default();
        cell.cache_bytes = 128 << 20;
        if what == "first_after_deletes" {
            // No merge takes them away.
            cell.fold.policy.l0_ratio_pct = 1_000_000;
        }
        let s = cell.open(Settings::default());
        load(&rt, &s, 1);
        cell.clock.jump(Duration::from_secs(16 * 60));
        rt.block_on(s.maintain()).unwrap();
        assert_eq!(s.memory_bytes().unwrap(), 0, "every row is in files");
        if what == "overlay" {
            load(&rt, &s, 50);
        }
        if what.starts_with("first_after") {
            take(&rt, &s);
        }
        if what == "first_after_deletes" {
            cell.clock.jump(Duration::from_secs(16 * 60));
            rt.block_on(s.maintain()).unwrap();
        }
        let o = BeginOptions::new(Isolation::ReadCommitted);
        let t = s.begin(o, Limits::default()).unwrap();
        Self {
            rt,
            view: t.view().unwrap(),
            t,
            chunk: Chunk::new(),
            k: 0,
            _store: s,
        }
    }

    /// A statement's many reads, as a nested loop makes them.
    fn get(&mut self, odd: u32) {
        let (t, view, at) = (&self.t, self.view, &mut self.k);
        self.rt.block_on(async {
            for _ in 0..GETS {
                *at = (*at + 7_919) % ROWS;
                let k = key(*at * 2 + odd);
                let read = t.read(view, &k, |v| v.map(|v| black_box(v).len()));
                assert_eq!(read.await.unwrap().is_some(), odd == 0);
            }
        });
    }

    fn scan(&mut self) {
        let (from, to) = (key(0), key(u32::MAX));
        let (t, view, chunk) = (&self.t, self.view, &mut self.chunk);
        chunk.restart();
        let (rows, bytes) = self.rt.block_on(async {
            let (mut rows, mut bytes) = (0, 0);
            loop {
                let r = t.scan(view, Included(&from), Excluded(&to), chunk).await;
                r.unwrap();
                for i in 0..chunk.len() {
                    let (k, v) = chunk.row(i);
                    bytes += k.len() + v.len();
                }
                rows += chunk.len();
                if !chunk.more() {
                    return (rows, bytes);
                }
            }
        });
        assert_eq!(rows, ROWS as usize);
        black_box(bytes);
    }

    /// A statement that looks for the first row.
    fn first(&mut self) {
        let (from, to) = (key(0), key(u32::MAX));
        let (t, view, chunk) = (&self.t, self.view, &mut self.chunk);
        chunk.restart();
        chunk.expect(1);
        self.rt.block_on(async {
            while {
                let r = t.scan(view, Included(&from), Excluded(&to), chunk).await;
                r.unwrap();
                chunk.is_empty()
            } {}
        });
        black_box(chunk.row(0));
    }

    fn run(&mut self, what: &str) {
        match what {
            "get" => self.get(0),
            "absent" => self.get(1),
            w if w.starts_with("first") => self.first(),
            _ => self.scan(),
        }
    }
}

/// Fails when `what` allocates more than `most` times an operation.
fn allocations(b: &mut Bench, what: &str, n: usize, per: usize, most: f64) {
    let region = Region::new(GLOBAL);
    (0..n).for_each(|_| b.run(what));
    let got = region.change().allocations as f64 / (n * per) as f64;
    assert!(got <= most, "{what}: {got:.3} allocations, at most {most}");
}

fn bench(c: &mut Criterion) {
    if let Ok(spec) = std::env::var("PSCALE_FILES_LOOP") {
        let (what, n) = spec.split_once(':').expect("<what>:<n>");
        let mut b = Bench::new(what);
        (0..n.parse::<u64>().expect("a count")).for_each(|_| b.run(what));
        std::process::exit(0);
    }
    let mut g = c.benchmark_group("files");
    let mut b = Bench::new("get");
    (0..200).for_each(|_| b.run("get"));
    g.throughput(Throughput::Elements(GETS as u64));
    for what in ["get", "absent"] {
        allocations(&mut b, what, 20, GETS, 6.0);
        g.bench_function(what, |x| x.iter(|| b.run(what)));
    }
    g.throughput(Throughput::Elements(u64::from(ROWS)));
    for what in ["scan", "overlay"] {
        let mut b = Bench::new(what);
        b.run(what);
        allocations(&mut b, what, 3, ROWS as usize, 0.05);
        g.bench_function(what, |x| x.iter(|| b.run(what)));
    }
    // One row, with none deleted before it, then with all but a hundred: in files, and in memory (AC-604).
    g.throughput(Throughput::Elements(1));
    for what in [
        "first",
        "first_after_deletes",
        "first_after_deletes_in_memory",
    ] {
        let mut b = Bench::new(what);
        b.run(what);
        g.bench_function(what, |x| x.iter(|| b.run(what)));
    }
}

criterion_group!(benches, bench);
criterion_main!(benches);
