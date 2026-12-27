//! Rows that came in sheets beside the same rows one by one (OQ-109): making and applying them, and what
//! readers of either pay. Reports time per row.

use std::hint::black_box;
use std::ops::Bound::{Excluded, Included};
use std::ops::ControlFlow;
use std::sync::Arc;

use criterion::{BatchSize, Criterion, Throughput, criterion_group, criterion_main};
use pscale_bucket::{Added, Parts, Sheet, SheetWriter, VersionRef, Write};
use pscale_clock::Timestamp;

const ROWS: u64 = 1_000_000;
/// Fewer than these are no sheet.
const FEWEST: usize = 64;
const VALUE: [u8; 60] = [1; 60];

fn key(i: u64) -> [u8; 24] {
    let mut k = [0; 24];
    k[7] = 5;
    k[11] = 64;
    k[16..].copy_from_slice(&i.to_be_bytes());
    k
}

fn sheets() -> Vec<Arc<Sheet>> {
    let (mut all, mut w) = (Vec::new(), SheetWriter::default());
    for i in 0..ROWS {
        if w.push(&key(i), &VALUE) == Added::Full {
            all.extend(w.take().map(Arc::new));
            w.push(&key(i), &VALUE);
        }
    }
    all.extend(w.take().map(Arc::new));
    all
}

fn filled(c: &mut Criterion) {
    let at = Timestamp::from_parts(1, 0);
    let mut g = c.benchmark_group("sheets/million");
    g.throughput(Throughput::Elements(ROWS));
    g.sample_size(10);
    g.bench_function("write", |b| b.iter(sheets));
    let all = sheets();
    let record: Vec<u8> = all.iter().flat_map(|s| s.bytes()).copied().collect();
    g.bench_function("of_record", |b| {
        b.iter(|| {
            let (mut rest, mut left, mut n) = (&record[..], ROWS as usize, 0);
            while left >= FEWEST {
                let (sheet, behind) = Sheet::of_record(rest, left).expect("rows enough");
                left -= black_box(sheet).len();
                (rest, n) = (behind, n + 1);
            }
            n
        })
    });
    let of = |sheets: &[Arc<Sheet>]| {
        let mut m = Parts::new();
        for s in sheets {
            m.apply_sheet(at, s).unwrap();
        }
        m
    };
    let row = |i| -> Write { (Box::from(key(i)), Some(Box::from(VALUE))) };
    g.bench_function("apply/sheets", |b| b.iter(|| of(&all)));
    g.bench_function("apply/rows", |b| {
        b.iter_batched(
            || (0..ROWS).map(row).collect::<Vec<_>>(),
            |rows| {
                let mut m = Parts::new();
                m.apply_sorted(at, rows).unwrap();
                m
            },
            BatchSize::PerIteration,
        )
    });
    let mut one_by_one = Parts::new();
    one_by_one
        .apply_sorted(at, (0..ROWS).map(row).collect())
        .unwrap();
    g.sample_size(50);
    for (name, m) in [("sheets", &of(&all)), ("rows", &one_by_one)] {
        let value = |v: &VersionRef<'_>| v.value.map(|v| usize::from(v[50]));
        let mut from = 0;
        g.throughput(Throughput::Elements(1));
        g.bench_function(format!("get/{name}"), |b| {
            b.iter(|| {
                from = (from + 611_953) % ROWS;
                m.get(black_box(&key(from)), at).as_ref().and_then(value)
            })
        });
        g.throughput(Throughput::Elements(64));
        for (how, apart) in [("near", 1_000), ("far", 7_919_333)] {
            g.bench_function(format!("get_64_{how}/{name}"), |b| {
                b.iter(|| {
                    from = (from + 7_919) % ROWS;
                    let keys: [_; 64] =
                        std::array::from_fn(|i| key((from + i as u64 * apart) % ROWS));
                    let mut seen = [None; 64];
                    m.get_many(&keys.each_ref().map(|k| &k[..]), at, &mut seen);
                    let seen = seen.iter().flatten();
                    black_box(seen.filter_map(value).sum::<usize>())
                })
            });
        }
        for rows in [1, 20, 100_000] {
            g.throughput(Throughput::Elements(rows));
            g.bench_function(format!("visit_{rows}/{name}"), |b| {
                b.iter(|| {
                    from = (from + 61_843) % (ROWS - rows);
                    let (start, end) = (key(from), key(from + rows));
                    let all = m.scan_versions(Included(&start), Excluded(&end), at);
                    let mut bytes = 0;
                    let _ = all.visit(|key, value, _| {
                        bytes += usize::from(key[23]) + usize::from(value.map_or(0, |v| v[50]));
                        ControlFlow::Continue(())
                    });
                    black_box(bytes)
                })
            });
        }
    }
    g.finish();
}

criterion_group!(benches, filled);
criterion_main!(benches);
