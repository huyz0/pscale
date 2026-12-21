//! The log store's hot path: a flush of a 64 KiB window (16 groups, one 4 KiB entry each, plus
//! a commit record each), encoded and handed to the disk. `logstore/append_flush/null` measures
//! the store's own work on a disk that discards; `logstore/append_flush/direct` adds a real
//! `O_DIRECT` write and `fdatasync` in a temporary directory. Allocations per record are
//! asserted (budget 0, OQ-50's encode).

use std::alloc::System;
use std::hint::black_box;
use std::io;

use bytes::Bytes;
use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use pscale_logstore::{DirDisk, LogStore, Options};
use pscale_raft::{Entry, EntryKind};
use pscale_sim::LogDisk;
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

const GROUPS: u64 = 16;

/// A disk that keeps nothing.
struct Null;

impl LogDisk for Null {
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
    fn read_all(&mut self, _: u64, out: &mut Vec<u8>) -> io::Result<()> {
        out.clear();
        Ok(())
    }
    fn remove(&mut self, _: u64) -> io::Result<()> {
        Ok(())
    }
}

fn window<D: LogDisk>(s: &mut LogStore<D>, index: &mut u64, data: &Bytes) {
    *index += 1;
    for g in 0..GROUPS {
        let e = Entry {
            term: 1,
            index: *index,
            kind: EntryKind::Normal,
            data: data.clone(),
        };
        s.append(g, None, std::slice::from_ref(&e), None, Some(*index - 1));
    }
    s.flush().unwrap();
    if index.is_multiple_of(64) {
        for g in 0..GROUPS {
            s.purge(g, *index - 1, 1);
        }
    }
}

fn bench(c: &mut Criterion) {
    let data = Bytes::from(vec![7u8; 4 << 10]);
    let mut g = c.benchmark_group("logstore/append_flush");
    g.throughput(Throughput::Bytes(GROUPS * data.len() as u64));

    let (mut s, _) = LogStore::open(Null, Options::default()).unwrap();
    let mut index = 0;
    for _ in 0..16 {
        window(&mut s, &mut index, &data);
    }
    let region = Region::new(GLOBAL);
    for _ in 0..1_000 {
        window(&mut s, &mut index, &data);
    }
    let allocs = region.change().allocations;
    // Per window: the entries the bench builds are values, so any allocation is the store's.
    assert!(
        allocs <= 1_000 / 64 * 2 + 4,
        "logstore encode: {allocs} allocations over 1,000 windows of {GROUPS} records"
    );
    g.bench_function("null", |b| b.iter(|| window(&mut s, &mut index, &data)));

    let dir = tempfile::tempdir().unwrap();
    #[cfg(target_os = "linux")]
    let disk = DirDisk::open_direct(dir.path()).unwrap();
    #[cfg(not(target_os = "linux"))]
    let disk = DirDisk::open_buffered(dir.path()).unwrap();
    let (mut s, _) = LogStore::open(disk, Options::default()).unwrap();
    let mut index = 0;
    g.sample_size(20);
    g.bench_function("direct", |b| b.iter(|| window(&mut s, &mut index, &data)));
    g.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
