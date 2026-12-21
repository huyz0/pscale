//! Benchmarks of a compaction job (AC-115): `compact/merge`, eight L0 SSTs merged into a zstd
//! run of 200-byte rows with every overwritten version kept (horizon 0), and `compact/gc`, the
//! same inputs at a horizon above every commit, so the GC filter drops each overwritten
//! version and the deletes. Throughput is input versions. Allocation counts are asserted in
//! `tests/alloc.rs`; `scripts/compaction-oracle.sh --baseline` times Postgres 17's `VACUUM FULL` of the
//! same rows for the comparison. `flush/rows` builds the L0 SST of a frozen part of 100-byte rows
//! (AC-139; its measure is `COPY` into a table with a primary key).

#[path = "../tests/common/mod.rs"]
mod common;

use common::{Commit, Op, Store, TestKeys, key};
use criterion::{Criterion, Throughput, criterion_main};
use pscale_bucket::Memtable;
use pscale_clock::Timestamp;
use pscale_fold::compact::{self, Job, Options, Policy, plan};
use pscale_fold::flush::flush;
use pscale_sst::manifest::SstSet;
use pscale_sst::read::MemObject;
use pscale_sst::zone::NoZones;
use pscale_sst::{Uncached, WriterOptions};
use std::hint::black_box;

/// Rows in the run; each of the eight L0 SSTs rewrites an eighth of them.
pub const ROWS: u32 = 100_000;
const DBS: u64 = 4;
const L0: u32 = 8;

/// A 170-byte value: the run's (round 0) or an update's, compressible as OLTP rows are.
fn value(k: u32, round: u32) -> Vec<u8> {
    (0..170u32)
        .map(|j| (k.wrapping_mul(31).wrapping_add(j * 7 + round * 13) % 251) as u8)
        .collect()
}

/// Row `i` of the run: 16-byte key across four databases.
fn row_key(i: u32) -> Vec<u8> {
    key(u64::from(i) % DBS + 1, 0, i / DBS as u32)
}

/// The set: a zstd run of `ROWS` rows (itself compacted from L0), and eight L0 SSTs that
/// each update a distinct eighth of the rows, one in 64 of them a delete.
fn setup() -> (Store, SstSet, TestKeys, u64) {
    let keys = TestKeys::new();
    let mut store = Store {
        block_size: pscale_sst::WriterOptions::default().block_size,
        ..Store::default()
    };
    let mut set = SstSet::default();
    let base: Vec<Commit> = (0..ROWS)
        .map(|i| (1, Op::Put(row_key(i), value(i, 0))))
        .collect();
    store.fold(&mut set, &base, 1, &keys);
    let into_run = Policy {
        l0_merge_files: 1,
        ..Policy::default()
    };
    let job = plan(&set, &into_run, 1).unwrap();
    store
        .run(&job, &set, &keys, &Options::default())
        .unwrap()
        .edit(&job, &mut set)
        .unwrap();
    let mut ts = 1;
    for round in 1..=L0 {
        ts += 1;
        let batch: Vec<Commit> = (0..ROWS)
            .filter(|i| i % L0 == round - 1)
            .map(|i| {
                let op = if i % 64 == 0 {
                    Op::Del(row_key(i))
                } else {
                    Op::Put(row_key(i), value(i, round))
                };
                (ts, op)
            })
            .collect();
        store.fold(&mut set, &batch, u64::from(round) + 1, &keys);
    }
    (store, set, keys, ts)
}

fn job_bench(c: &mut Criterion, name: &str, horizon: u64, s: &(Store, SstSet, TestKeys, u64)) {
    let (store, set, keys, _) = s;
    let policy = Policy {
        l0_files_max: L0 as usize,
        ..Policy::default()
    };
    let job: Job = plan(set, &policy, horizon).unwrap();
    assert!(job.level == 1 && job.bottom);
    let srcs = store.sources(&job);
    let refs: Vec<&Uncached<MemObject>> = srcs.iter().collect();
    let versions: u64 = job.inputs.iter().map(|e| e.meta.entries).sum();
    let opts = Options::default();
    let mut g = c.benchmark_group("compact");
    g.sample_size(10);
    g.throughput(Throughput::Elements(versions));
    g.bench_function(name, |b| {
        b.iter(|| {
            let mut outs = Store::default();
            let out = pollster::block_on(compact::run(
                &job, &set.drops, &refs, keys, NoZones, &opts, &mut outs,
            ))
            .unwrap();
            black_box(out.stats.written)
        });
    });
    g.finish();
}

fn flush_bench(c: &mut Criterion) {
    let keys = TestKeys::new();
    let mut table = Memtable::new();
    for i in 0..2 * ROWS {
        // Commits arrive in no key order.
        let k = i.wrapping_mul(7_919) % (2 * ROWS);
        let ts = Timestamp::from_u64(u64::from(i) + 1);
        table
            .apply(&key(1, 0, k), ts, Some(&value(k, 0)[..100]))
            .unwrap();
    }
    let opts = WriterOptions {
        boundary_len: 12,
        ..WriterOptions::default()
    };
    let mut g = c.benchmark_group("flush");
    g.sample_size(10);
    g.throughput(Throughput::Elements(u64::from(2 * ROWS)));
    g.bench_function("rows", |b| {
        b.iter(|| black_box(flush(&table, 1, &opts, NoZones, &keys).unwrap()));
    });
    g.finish();
}

/// Runs every benchmark of the crate.
pub fn benches() {
    let mut c = Criterion::default().configure_from_args();
    flush_bench(&mut c);
    let s = setup();
    job_bench(&mut c, "merge", 0, &s);
    let top = s.3;
    job_bench(&mut c, "gc", top, &s);
}

criterion_main!(benches);
