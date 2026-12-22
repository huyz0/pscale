//! AC-110, AC-139: the merge and the flush allocate per block and per output, never per version.
//!
//! Inputs use the writer's default block size, as compaction's own outputs do; with 512-byte
//! blocks the per-block costs (a key derivation, a page) would read as per-version ones.

mod common;

use common::{Commit, Op, Store, TestKeys, key};
use pscale_bucket::Memtable;
use pscale_clock::Timestamp;
use pscale_fold::compact::{Options, Policy, plan};
use pscale_fold::flush::flush;
use pscale_sst::WriterOptions;
use pscale_sst::manifest::SstSet;
use pscale_sst::zone::NoZones;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct Counting;

thread_local! {
    static ALLOCS: Cell<u64> = const { Cell::new(0) };
}

// SAFETY: forwards to the system allocator unchanged; only counts calls.
#[allow(unsafe_code)]
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.with(|a| a.set(a.get() + 1));
        // SAFETY: the caller's contract for `alloc` is passed on unchanged.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` came from `System.alloc` with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn allocs() -> u64 {
    ALLOCS.with(Cell::get)
}

/// Two L0 SSTs of `rows` keys with two versions each, in one database.
fn job_allocs(rows: u32) -> (u64, u64) {
    let keys = TestKeys::new();
    let mut commits: Vec<Commit> = Vec::new();
    let mut ts: u64 = 0;
    for k in 0..rows {
        for _ in 0..2 {
            ts += 1;
            commits.push((ts, Op::Put(key(1, 0, k), vec![(ts % 251) as u8; 40])));
        }
    }
    let mut set = SstSet::default();
    let mut store = Store {
        block_size: pscale_sst::WriterOptions::default().block_size,
        ..Store::default()
    };
    let half = |r: usize| -> Vec<Commit> { commits.iter().skip(r).step_by(2).cloned().collect() };
    store.fold(&mut set, &half(0), 1, &keys);
    store.fold(&mut set, &half(1), 2, &keys);
    let policy = Policy {
        l0_merge_files: 2,
        ..Policy::default()
    };
    let job = plan(&set, &policy, ts / 2).unwrap();
    let before = allocs();
    let out = store.run(&job, &set, &keys, &Options::default()).unwrap();
    let n = allocs() - before;
    (n, out.stats.read)
}

#[test]
fn merging_allocates_per_block_not_per_version() {
    let (small, read_small) = job_allocs(2_000);
    let (large, read_large) = job_allocs(32_000);
    let versions = read_large - read_small;
    let per_1k = (large - small) * 1000 / versions;
    assert!(
        per_1k < 20,
        "{per_1k} allocations per 1000 versions ({small} for {read_small}, {large} for {read_large})"
    );
}

/// The allocations of folding `rows` rows of 100 bytes.
fn flush_allocs(rows: u32) -> u64 {
    let keys = TestKeys::new();
    let mut table = Memtable::new();
    for i in 0..rows {
        let ts = Timestamp::from_u64(u64::from(i) + 1);
        table.apply(&key(1, 0, i), ts, Some(&[7; 100])).unwrap();
    }
    let before = allocs();
    flush(&table, 1, &WriterOptions::default(), NoZones, &keys).unwrap();
    allocs() - before
}

#[test]
fn a_flush_allocates_per_block_not_per_row() {
    let (small, large) = (flush_allocs(2_000), flush_allocs(32_000));
    let per_1k = (large - small) / 30;
    assert!(
        per_1k < 20,
        "{per_1k} allocations per 1000 rows ({small}, {large})"
    );
}
