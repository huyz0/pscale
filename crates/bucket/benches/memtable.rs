//! The memtable: a point read at a timestamp, visibility per row over a range scan, and the rows of
//! a commit going in. Reports time (criterion) and allocations per operation.

use std::alloc::System;
use std::hint::black_box;
use std::ops::Bound::{Included, Unbounded};

use criterion::{BatchSize, Criterion, Throughput, criterion_group, criterion_main};
use pscale_bucket::{Entry, Memtable, Write};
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

criterion_group!(benches, bench);
criterion_main!(benches);
