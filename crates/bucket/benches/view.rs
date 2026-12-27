//! Reads over a bucket's files, warm: a point read of a compacted table and of one with L0
//! files on top, an absent key, and a scan per row alone and under a memory overlay (AC-139); and 64
//! rows known to be there, in files that lie apart and in files that lie over one another (AC-311);
//! and short reads by four threads at once, of files that lie over one another (AC-612).
//! Reports time (criterion) and allocations per operation.

use std::alloc::System;
use std::hint::black_box;
use std::ops::Bound;
use std::sync::Arc;
use std::time::{Duration, Instant};

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use futures_util::FutureExt;
use pscale_blob::block_on;
use pscale_bucket::{At, Cursor, MergeScan, Parts, View};
use pscale_sst::KeyRange;
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[path = "../tests/common/mod.rs"]
mod common;
use common::{Row, World, key, ts};

#[global_allocator]
static GLOBAL: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

const KEYS: u32 = 200_000;
const SCAN_ROWS: usize = 100_000;

/// A 100-byte row, about pgbench's `accounts`.
fn rows(from: u32, step: usize, t: u64) -> Vec<Row> {
    (from..KEYS)
        .step_by(step)
        .map(|k| {
            let mut v = vec![b' '; 100];
            v[..4].copy_from_slice(&k.to_be_bytes());
            (key(1, 1, k * 2), t, Some(v))
        })
        .collect()
}

/// A run, and `l0` newer files each holding every 50th key.
fn view(l0: u64) -> (World, Arc<View>) {
    let mut w = World::new(32 * 1024);
    w.writer = pscale_sst::WriterOptions {
        boundary_len: 12,
        ..pscale_sst::WriterOptions::default()
    };
    w.file(1, &rows(0, 1, 1), &KeyRange::all());
    for i in 0..l0 {
        w.file(0, &rows(i as u32, 50, 2 + i), &KeyRange::all());
    }
    let v = Arc::new(View::new(
        Arc::new(w.manifest.clone()),
        &w.roomy_cache(),
        w.keys.clone(),
    ));
    (w, v)
}

/// Four files, each with the rows that came after those of the one before.
fn apart() -> (World, Arc<View>) {
    let mut w = World::new(32 * 1024);
    let all = rows(0, 1, 1);
    for (i, some) in all.chunks(all.len() / 4).enumerate() {
        w.file(u8::from(i == 0), some, &KeyRange::all());
    }
    let v = View::new(
        Arc::new(w.manifest.clone()),
        &w.roomy_cache(),
        w.keys.clone(),
    );
    (w, Arc::new(v))
}

/// Fails the bench when an operation allocates more than `most` times: 4 for a point read (its
/// boxed waits and the value it hands out), 0.05 for a row of a scan.
fn allocations(label: &str, most: f64, n: usize, per: usize, mut f: impl FnMut()) {
    let region = Region::new(GLOBAL);
    (0..n).for_each(|_| f());
    let got = region.change().allocations as f64 / (n * per) as f64;
    assert!(got <= most, "{label}: {got:.3} allocations, at most {most}");
}

fn scan_files(w: &World, v: &Arc<View>) -> usize {
    let mut c = Cursor::new(v.clone(), KeyRange::all(), ts(99));
    let (mut n, mut bytes) = (0, 0);
    while n < SCAN_ROWS {
        match c.advance().unwrap() {
            At::Row => {
                let (k, val) = c.row();
                bytes += k.len() + val.len();
                n += 1;
            }
            At::Fill => block_on(&w.time, c.fill()).unwrap(),
            At::End => break,
        }
    }
    bytes
}

/// The scan as a query runs it: chunks of memory over the files.
fn scan_merged(w: &World, v: &Arc<View>, parts: &Parts) -> usize {
    let mut scan = MergeScan::new(KeyRange::all(), ts(99));
    let (mut n, mut bytes) = (0, 0);
    while scan.rest().is_some() && n < SCAN_ROWS {
        scan.chunk(|r, out| {
            out.note_from(64);
            let end = r.end.as_deref().map_or(Bound::Unbounded, Bound::Excluded);
            for e in parts.scan_versions(Bound::Included(&r.start), end, ts(99)) {
                if let Some(v) = e.visible
                    && !out.push(e.key, v.value)
                {
                    break;
                }
            }
            Ok::<_, ()>(Some(v.clone()))
        })
        .unwrap();
        loop {
            match scan.advance().unwrap() {
                At::Row => {
                    let (k, val) = scan.row();
                    bytes += k.len() + val.len();
                    n += 1;
                    if n == SCAN_ROWS {
                        break;
                    }
                }
                At::Fill => block_on(&w.time, scan.fill()).unwrap(),
                At::End => break,
            }
        }
    }
    bytes
}

/// Ten rows from the `i`th key on, of blocks that are all warm.
fn scan_ten(v: &Arc<View>, i: u32) {
    let range = KeyRange::new(&key(1, 1, i * 2), &key(1, 1, i * 2 + 20));
    let mut c = Cursor::new(v.clone(), range, ts(99));
    loop {
        match c.advance().unwrap() {
            At::Row => drop(black_box(c.lent().1.clone())),
            At::Fill => c.fill().now_or_never().expect("all is warm").unwrap(),
            At::End => break,
        }
    }
}

/// How long four threads take for `n` of `op` each, with keys far apart.
fn by_threads(n: u64, op: impl Fn(u32) + Sync) -> Duration {
    let start = Instant::now();
    std::thread::scope(|s| {
        for t in 0..4 {
            let op = &op;
            s.spawn(move || {
                let mut i = t * 50_021;
                for _ in 0..n {
                    i = (i + 7_919) % (KEYS - 10);
                    op(i);
                }
            });
        }
    });
    start.elapsed()
}

fn bench(c: &mut Criterion) {
    let mut g = c.benchmark_group("view");
    for l0 in [0, 4, 8] {
        let (w, v) = view(l0);
        let mut i = 0u32;
        let mut point = |odd: u32| {
            i = (i + 7_919) % KEYS;
            let got = block_on(&w.time, v.get(&key(1, 1, i * 2 + odd), ts(99))).unwrap();
            assert_eq!(got.is_some(), odd == 0);
            black_box(got);
        };
        (0..20_000).for_each(|_| point(0));
        allocations(&format!("get, {l0} L0"), 4.0, 1_000, 1, || point(0));
        g.throughput(Throughput::Elements(1));
        g.bench_function(format!("get_warm_{l0}_l0"), |b| b.iter(|| point(0)));
        g.bench_function(format!("get_absent_{l0}_l0"), |b| b.iter(|| point(1)));
        g.throughput(Throughput::Elements(SCAN_ROWS as u64));
        scan_files(&w, &v);
        allocations(&format!("scan row, {l0} L0"), 0.05, 3, SCAN_ROWS, || {
            black_box(scan_files(&w, &v));
        });
        g.bench_function(format!("scan_{l0}_l0_per_row"), |b| {
            b.iter(|| black_box(scan_files(&w, &v)))
        });
        let mut parts = Parts::new();
        for (k, _, v) in rows(7, 100, 0) {
            parts.apply(&k, ts(50), v.as_deref()).unwrap();
        }
        g.bench_function(format!("scan_{l0}_l0_under_memory_per_row"), |b| {
            b.iter(|| black_box(scan_merged(&w, &v, &parts)))
        });
    }
    g.throughput(Throughput::Elements(1));
    let (w, v) = view(4);
    // All of it is warm for the threads, which wait for nothing.
    for i in 0..KEYS {
        black_box(block_on(&w.time, v.get(&key(1, 1, i * 2), ts(99))).unwrap());
    }
    let mut all = Cursor::new(v.clone(), KeyRange::all(), ts(99));
    loop {
        match all.advance().unwrap() {
            At::Row => {}
            At::Fill => block_on(&w.time, all.fill()).unwrap(),
            At::End => break,
        }
    }
    // What the threads share is what the bucket counts.
    g.bench_function("scan_10_by_4_threads", |b| {
        b.iter_custom(|n| by_threads(n, |i| scan_ten(&v, i)))
    });
    g.bench_function("get_by_4_threads", |b| {
        b.iter_custom(|n| {
            by_threads(n, |i| {
                let got = v.get(&key(1, 1, i * 2), ts(99)).now_or_never();
                black_box(got.expect("all is warm").unwrap());
            })
        })
    });
    g.throughput(Throughput::Elements(64));
    for (name, (w, v)) in [("apart", apart()), ("over", view(3))] {
        // The rows of a join's key: every 40th.
        let mut i = 0;
        let mut look = || {
            i = (i + 7_919) % (KEYS - 64 * 40);
            let keys: Vec<_> = (0..64).map(|n| key(1, 1, (i + n * 40) * 2)).collect();
            let keys: Vec<&[u8]> = keys.iter().map(Vec::as_slice).collect();
            let got = block_on(&w.time, v.get_many(&keys, ts(99), true)).unwrap();
            assert!(got.iter().all(Option::is_some));
            black_box(got);
        };
        (0..2_000).for_each(|_| look());
        g.bench_function(format!("get_64_known_{name}"), |b| b.iter(&mut look));
    }
    g.finish();
}

criterion_group! {
    name = benches;
    config = Criterion::default().sample_size(20)
        .warm_up_time(std::time::Duration::from_millis(500))
        .measurement_time(std::time::Duration::from_secs(2));
    targets = bench
}
criterion_main!(benches);
