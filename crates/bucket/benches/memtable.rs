//! The memtable: a point read at a timestamp, visibility per row over a range scan, and the rows of
//! a commit going in. Reports time (criterion) and allocations per operation.

use std::alloc::System;
use std::hint::black_box;
use std::ops::Bound::{Excluded, Included, Unbounded};
use std::ops::ControlFlow;

use criterion::{BatchSize, Criterion, Throughput, criterion_group, criterion_main};
use pscale_bucket::{Entry, Memtable, Parts, VersionRef, Write};
use pscale_clock::Timestamp;
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

const KEYS: u64 = 100_000;
const VERSIONS: u64 = 4;
const SCAN_ROWS: usize = 1_000;

fn key(i: u64) -> [u8; 16] {
    let mut k = [0u8; 16];
    k[..8].copy_from_slice(b"tbl1/pk/");
    k[8..].copy_from_slice(&i.to_be_bytes());
    k
}

fn table() -> Memtable {
    let mut m = Memtable::new();
    for v in 1..=VERSIONS {
        for i in 0..KEYS {
            m.apply(
                &key(i),
                Timestamp::from_parts(v * 1_000, 0),
                Some(&[v as u8; 100]),
            )
            .unwrap();
        }
    }
    m
}

fn allocations(label: &str, mut f: impl FnMut()) {
    let region = Region::new(GLOBAL);
    for _ in 0..1_000 {
        f();
    }
    let stats = region.change();
    // The budget is 0 allocations per read: the bench fails rather than
    // reporting a number nobody reads.
    assert_eq!(
        stats.allocations, 0,
        "{label} allocated {} times in 1,000 reads",
        stats.allocations
    );
}

fn bench(c: &mut Criterion) {
    let m = table();
    let mut i = 0u64;
    // A reader between the second and third versions: a two-step walk.
    let at = Timestamp::from_parts(2_500, 0);
    let mut point = || {
        i = (i + 7_919) % KEYS;
        black_box(m.get(black_box(&key(i)), at));
    };
    allocations("point read", &mut point);
    c.bench_function("memtable/point_read_at_ts", |b| b.iter(&mut point));

    let start = key(KEYS / 2);
    let mut scan = || {
        let n = m
            .scan(Included(&start[..]), Unbounded, at)
            .take(SCAN_ROWS)
            .map(|(_, v)| v.len())
            .sum::<usize>();
        black_box(n);
    };
    allocations("scan", &mut scan);
    let mut g = c.benchmark_group("memtable");
    g.throughput(Throughput::Elements(SCAN_ROWS as u64));
    g.bench_function("scan_visibility_per_row", |b| b.iter(&mut scan));
    g.finish();

    // Counters: few keys, each with every version since the last fold.
    let mut hot = Memtable::new();
    for v in 1..=10_000 {
        for i in 0..10 {
            hot.apply(&key(i), Timestamp::from_parts(v, 0), Some(&[1; 100]))
                .unwrap();
        }
    }
    c.bench_function("memtable/scan_10_hot_keys", |b| {
        b.iter(|| {
            let all = hot.scan_versions(Unbounded, Unbounded, Timestamp::from_parts(10_000, 0));
            let value = |e: Entry<'_>| e.visible?.value.map(<[u8]>::len);
            black_box(all.filter_map(value).sum::<usize>())
        })
    });

    // A short scan must not pay for what a long one asks for ahead. The rows came in no order, so
    // that neighbours by key are not neighbours in memory.
    let mut parts = Parts::default();
    for i in 0..KEYS {
        let row = (Box::from(key(i * 7_919 % KEYS)), Some([1; 100][..].into()));
        let ts = Timestamp::from_parts(i + 1, 0);
        parts.apply_sorted(ts, vec![row]).unwrap();
    }
    let mut g = c.benchmark_group("memtable/visit");
    for rows in [1, 5, 20, 100, KEYS] {
        let mut from = 0;
        g.throughput(Throughput::Elements(rows));
        g.bench_function(format!("{rows}_rows"), |b| {
            b.iter(|| {
                from = (from + 61_843) % (KEYS - rows + 1);
                let (start, end) = (key(from), key(from + rows));
                let at = Timestamp::from_parts(KEYS, 0);
                let all = parts.scan_versions(Included(&start), Excluded(&end), at);
                let mut bytes = 0;
                let _ = all.visit(|key, value, _| {
                    bytes += usize::from(key[15]) + usize::from(value.map_or(0, |v| v[50]));
                    ControlFlow::Continue(())
                });
                black_box(bytes)
            })
        });
    }
    // Stopped by its reader, as below a `LIMIT`: what was asked for ahead is for nothing.
    for rows in [1, 5, 20] {
        let mut from = 0;
        g.throughput(Throughput::Elements(rows));
        g.bench_function(format!("stopped_after_{rows}"), |b| {
            b.iter(|| {
                from = (from + 61_843) % (KEYS - rows + 1);
                let start = key(from);
                let at = Timestamp::from_parts(KEYS, 0);
                let all = parts.scan_versions(Included(&start), Unbounded, at);
                let (mut bytes, mut left) = (0, rows);
                let _ = all.visit(|key, value, _| {
                    bytes += usize::from(key[15]) + usize::from(value.map_or(0, |v| v[50]));
                    left -= 1;
                    if left == 0 {
                        return ControlFlow::Break(());
                    }
                    ControlFlow::Continue(())
                });
                black_box(bytes)
            })
        });
    }
    g.finish();

    // 100 rows of one commit: neighbours, spread out, and new ones behind the last.
    let mut g = c.benchmark_group("memtable/commit_100_rows");
    for (name, from, step) in [
        ("side_by_side", 500, 1),
        ("spread", 0, 97),
        ("new", KEYS, 1),
    ] {
        let writes = |from: u64| -> Vec<Write> {
            let row = |i: u64| (Box::from(key(from + i * step)), Some([9; 100][..].into()));
            (0..100).map(row).collect()
        };
        for sorted in [false, true] {
            let how = if sorted { "in_order" } else { "each" };
            let mut m = table();
            let (mut ts, mut from) = (VERSIONS * 1_000, from);
            g.bench_function(format!("{name}/{how}"), |b| {
                b.iter_batched(
                    || {
                        from += if name == "new" { 100 } else { 0 };
                        writes(from)
                    },
                    |writes| {
                        ts += 1;
                        let ts = Timestamp::from_parts(ts, 0);
                        if sorted {
                            m.apply_sorted(ts, writes).unwrap();
                        } else {
                            for (key, value) in writes {
                                m.apply_owned(key, ts, value).unwrap();
                            }
                        }
                    },
                    BatchSize::SmallInput,
                )
            });
        }
    }
    g.finish();
}

/// Commits of 100 new rows each with an entry of an index in no order, behind keys of the shape that
/// the server gives them: numbers of a database, a table and an index, a tag, and the integers.
fn rows_and_index(c: &mut Criterion) {
    const COMMITS: u32 = 3_000;
    let key = |index: u8, values: &[u32]| -> Box<[u8]> {
        let mut k = vec![0, 0, 0, 0, 0, 0, 0, 5, 0, 0, 64, 1, 0, 0, 0, index];
        for v in values {
            k.push(1);
            k.extend((v ^ 1 << 31).to_be_bytes());
        }
        k.into()
    };
    let commit = |n: u32| -> Vec<Write> {
        let rows = n * 100..n * 100 + 100;
        let row = |i| (key(0, &[i]), Some(Box::from([1; 40])));
        let entry = |i: u32| {
            (
                key(1, &[i.wrapping_mul(7_919) % 100_003, i]),
                Some(Box::default()),
            )
        };
        let mut writes: Vec<Write> = rows.clone().map(row).chain(rows.map(entry)).collect();
        writes.sort();
        writes
    };
    let mut g = c.benchmark_group("memtable/rows_and_index");
    g.throughput(Throughput::Elements(u64::from(COMMITS) * 200));
    g.sample_size(10);
    g.bench_function("insert", |b| {
        b.iter_batched(
            || (0..COMMITS).map(commit).collect::<Vec<_>>(),
            |commits| {
                let mut m = Memtable::new();
                for (n, writes) in commits.into_iter().enumerate() {
                    let ts = Timestamp::from_parts(n as u64 + 1, 0);
                    m.apply_sorted(ts, writes).unwrap();
                }
                m
            },
            BatchSize::PerIteration,
        )
    });
    g.finish();
}

/// Rows of a table far larger than the processor's caches, in the order of their keys and in none.
fn large(c: &mut Criterion) {
    rows_and_index(c);
    const ROWS: u64 = 1_000_000;
    let at = Timestamp::from_parts(1, 0);
    for (name, step) in [("in_order", 1), ("in_no_order", 611_953)] {
        let mut g = c.benchmark_group(format!("memtable/million_{name}"));
        let write = |i: u64| (Box::from(key(i * step % ROWS)), Some(Box::from([1; 100])));
        g.throughput(Throughput::Elements(ROWS));
        g.sample_size(10);
        g.bench_function("insert", |b| {
            b.iter_batched(
                || (0..ROWS).map(write).collect::<Vec<Write>>(),
                |rows| {
                    let mut m = Memtable::new();
                    for (key, value) in rows {
                        m.apply_owned(key, at, value).unwrap();
                    }
                    m
                },
                BatchSize::PerIteration,
            )
        });
        let mut m = Memtable::new();
        for (key, value) in (0..ROWS).map(write) {
            m.apply_owned(key, at, value).unwrap();
        }
        g.sample_size(50);
        g.throughput(Throughput::Elements(64));
        // Keys as an index gives them, a thousand rows apart, and keys all over the table.
        for (how, apart) in [("near", 1_000), ("far", 7_919_333)] {
            for together in [false, true] {
                let mut from = 0;
                let label = if together { "together" } else { "each" };
                g.bench_function(format!("get_64_{how}/{label}"), |b| {
                    b.iter(|| {
                        from = (from + 7_919) % ROWS;
                        let keys: [_; 64] =
                            std::array::from_fn(|i| key((from + i as u64 * apart) % ROWS));
                        let keys = keys.each_ref().map(|k| &k[..]);
                        if together {
                            let mut seen = [None; 64];
                            m.get_many(&keys, at, &mut seen);
                            let value = |v: &Option<VersionRef<'_>>| {
                                v.as_ref()?.value.map(|v| usize::from(v[50]))
                            };
                            return black_box(seen.iter().filter_map(value).sum::<usize>());
                        }
                        let value = |k: &&[u8]| m.get(k, at)?.value.map(|v| usize::from(v[50]));
                        black_box(keys.iter().filter_map(value).sum::<usize>())
                    })
                });
            }
        }
        g.finish();
    }
}

criterion_group!(benches, bench, large);
criterion_main!(benches);
