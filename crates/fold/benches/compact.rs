//! Benchmarks of a compaction job (AC-115): `compact/merge`, eight L0 SSTs merged into a zstd
//! run of 200-byte rows with every overwritten version kept (horizon 0), and `compact/gc`, the
//! same inputs at a horizon above every commit, so the GC filter drops each overwritten
//! version and the deletes. Throughput is input versions. Allocation counts are asserted in
//! `tests/alloc.rs`; `scripts/compaction-oracle.sh --baseline` times Postgres 17's `VACUUM FULL` of the
//! same rows for the comparison. `compact/tiny` and `compact/wide` merge rows of 8 and of 1000
//! bytes, as `flush/tiny` and `flush/wide` do. `compact/tiny_over` and `flush/tiny_over` have the mark of a
//! dropped table before all rows, beside `compact/tiny_gc` and `flush/tiny` without (AC-516). `flush/rows` builds the L0 SST of a frozen part of 100-byte rows
//! (AC-139; its measure is `COPY` into a table with a primary key). `plan/dead` asks a full bucket when its
//! dead rows are due (AC-479).

#[path = "../tests/common/mod.rs"]
mod common;

use common::{Commit, Op, Store, TestKeys, key};
use criterion::{Criterion, Throughput, criterion_main};
use pscale_bucket::Memtable;
use pscale_clock::Timestamp;
use pscale_fold::compact::{self, DeadRows, Job, Options, Policy, dead::Dead, plan};
use pscale_fold::flush::flush;
use pscale_sst::manifest::SstSet;
use pscale_sst::read::MemObject;
use pscale_sst::zone::NoZones;
use pscale_sst::{Uncached, WriterOptions, over};
use std::hint::black_box;

/// Rows in the run; each of the eight L0 SSTs rewrites an eighth of them.
pub const ROWS: u32 = 100_000;
const DBS: u64 = 4;
const L0: u32 = 8;

/// A value of `len` bytes: the run's (round 0) or an update's, compressible as OLTP rows are.
fn value(k: u32, round: u32, len: usize) -> Vec<u8> {
    (0..len as u32)
        .map(|j| (k.wrapping_mul(31).wrapping_add(j * 7 + round * 13) % 251) as u8)
        .collect()
}

/// Row `i` of the run: 16-byte key across four databases.
fn row_key(i: u32) -> Vec<u8> {
    key(u64::from(i) % DBS + 1, 0, i / DBS as u32)
}

/// The key of a mark that a table is over which had the first rows of all.
fn mark() -> Vec<u8> {
    key(0, 0, 0)[..over::PREFIX].to_vec()
}

/// The set: a zstd run of `rows` rows (itself compacted from L0), and eight L0 SSTs that
/// each update a distinct eighth of the rows, one in 64 of them a delete. Values have `len` bytes.
///
/// `over`: a mark that a dropped table's rows are over lies before all of them.
fn setup(rows: u32, len: usize, over: bool) -> (Store, SstSet, TestKeys, u64) {
    let keys = TestKeys::new();
    let mut store = Store {
        block_size: pscale_sst::WriterOptions::default().block_size,
        ..Store::default()
    };
    let mut set = SstSet::default();
    let base: Vec<Commit> = (0..rows)
        .map(|i| (1, Op::Put(row_key(i), value(i, 0, len))))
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
        let batch: Vec<Commit> = (0..rows)
            .filter(|i| i % L0 == round - 1)
            .map(|i| {
                let op = if i % 64 == 0 {
                    Op::Del(row_key(i))
                } else {
                    Op::Put(row_key(i), value(i, round, len))
                };
                (ts, op)
            })
            .chain(over.then(|| (ts, Op::Put(mark(), over::value(9, true).to_vec()))))
            .collect();
        store.fold(&mut set, &batch, u64::from(round) + 1, &keys);
    }
    (store, set, keys, ts)
}

fn job_bench(c: &mut Criterion, name: &str, horizon: u64, s: &(Store, SstSet, TestKeys, u64)) {
    for read_back in [false, true] {
        let name = format!("{name}{}", if read_back { "" } else { "_unchecked" });
        job_bench_of(c, &name, horizon, s, read_back);
    }
}

fn job_bench_of(
    c: &mut Criterion,
    name: &str,
    horizon: u64,
    s: &(Store, SstSet, TestKeys, u64),
    read_back: bool,
) {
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
    let opts = Options {
        read_back,
        ..Options::default()
    };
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

fn flush_bench(c: &mut Criterion, name: &str, rows: u32, len: usize, over: bool) {
    let keys = TestKeys::new();
    let mut table = Memtable::new();
    for i in 0..rows {
        // Commits arrive in no key order.
        let k = i.wrapping_mul(7_919) % rows;
        let ts = Timestamp::from_u64(u64::from(i) + 1);
        table
            .apply(&key(1, 0, k), ts, Some(&value(k, 0, len)))
            .unwrap();
    }
    if over {
        let ts = Timestamp::from_u64(u64::from(rows) + 1);
        table
            .apply(&mark(), ts, Some(&over::value(9, true)))
            .unwrap();
    }
    let opts = WriterOptions {
        boundary_len: 12,
        ..WriterOptions::default()
    };
    let mut g = c.benchmark_group("flush");
    g.sample_size(10);
    g.throughput(Throughput::Elements(u64::from(rows)));
    g.bench_function(name, |b| {
        b.iter(|| black_box(flush(&table, 1, &opts, NoZones, &keys).unwrap()));
    });
    g.bench_function(format!("{name}_checked"), |b| {
        b.iter(|| {
            let built = flush(&table, 1, &opts, NoZones, &keys).unwrap();
            built.check(&NoZones, &keys).unwrap();
            black_box(built)
        });
    });
    g.finish();
}

/// When the dead rows of a full bucket are due: 1,024 databases in sixteen L0 files over a run.
fn due_bench(c: &mut Criterion) {
    let keys = TestKeys::new();
    let (mut store, mut set) = (Store::default(), SstSet::default());
    for file in 0..17 {
        let row = |db: u64| {
            let k = key(db + 1, 0, 1);
            let gone = file > 0 && db.is_multiple_of(3);
            let op = if gone {
                Op::Del(k)
            } else {
                Op::Put(k, value(1, file, 100))
            };
            (u64::from(file) + 1, op)
        };
        store.fold(
            &mut set,
            &(0..1_024).map(row).collect::<Vec<_>>(),
            u64::from(file),
            &keys,
        );
    }
    let rules = DeadRows::default();
    let mut g = c.benchmark_group("plan");
    g.throughput(Throughput::Elements(17 * 1_024));
    g.bench_function("dead", |b| {
        b.iter(|| Dead::of(black_box(&set), &rules.prices, &keys).due(&rules, 1_000));
    });
    g.finish();
}

/// Runs every benchmark of the crate.
pub fn benches() {
    let mut c = Criterion::default().configure_from_args();
    flush_bench(&mut c, "rows", 2 * ROWS, 100, false);
    flush_bench(&mut c, "tiny", 2 * ROWS, 8, false);
    flush_bench(&mut c, "tiny_over", 2 * ROWS, 8, true);
    flush_bench(&mut c, "wide", ROWS / 2, 1000, false);
    let s = setup(ROWS, 170, false);
    job_bench(&mut c, "merge", 0, &s);
    job_bench(&mut c, "gc", s.3, &s);
    let s = setup(ROWS, 8, false);
    job_bench(&mut c, "tiny", 0, &s);
    job_bench(&mut c, "tiny_gc", s.3, &s);
    let s = setup(ROWS, 8, true);
    job_bench(&mut c, "tiny_over", s.3, &s);
    let s = setup(ROWS / 4, 1000, false);
    job_bench(&mut c, "wide", 0, &s);
    due_bench(&mut c);
}

criterion_main!(benches);
