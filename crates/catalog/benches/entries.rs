//! The entries of an index that is built: taken as the rows come, and sorted. Reports time per entry.

use std::hint::black_box;

use criterion::{BatchSize, Criterion, Throughput, criterion_group, criterion_main};
use pscale_catalog::key;
use pscale_exec::memory::MemoryBudget;

#[path = "../src/build/entries.rs"]
#[allow(dead_code, unused_imports)]
mod entries;

use entries::Entries;

const ENTRIES: u32 = 300_000;

/// What entry `i` is of.
type Of<'a> = &'a dyn Fn(u32) -> Vec<u8>;

fn bench(c: &mut Criterion) {
    let budget = MemoryBudget::new(1 << 30);
    // The place of the index, then what is indexed, then the row's own key.
    let filled = |of: Of<'_>| {
        let mut e = Entries::new(budget.reservation());
        for i in 0..ENTRIES {
            let key = [&[5; key::PREFIX][..], &of(i)].concat();
            assert!(e.push(&key, &[]).unwrap());
        }
        e
    };
    let own = |i: u32| (i ^ 1 << 31).to_be_bytes();
    let shapes: [(&str, Of<'_>); 4] = [
        ("in_order", &|i| own(i).to_vec()),
        ("of_a_thousand_values", &|i| {
            [own(i % 1_000), own(i)].concat()
        }),
        ("in_no_order", &|i| {
            [own(i.wrapping_mul(2_654_435_761)), own(i)].concat()
        }),
        ("of_text", &|i| {
            format!("customer-{:07}", i.wrapping_mul(7_919) % ENTRIES).into_bytes()
        }),
    ];
    let mut g = c.benchmark_group("entries");
    g.throughput(Throughput::Elements(u64::from(ENTRIES)));
    g.sample_size(10);
    for (name, of) in shapes {
        g.bench_function(format!("take/{name}"), |b| b.iter(|| filled(of)));
        let sort = |mut e: Entries| {
            e.sort();
            e
        };
        g.bench_function(format!("sort/{name}"), |b| {
            b.iter_batched(|| filled(of), sort, BatchSize::PerIteration)
        });
        let sorted = sort(filled(of));
        g.bench_function(format!("read/{name}"), |b| {
            b.iter(|| sorted.iter().map(|e| black_box(e.0).len()).sum::<usize>())
        });
    }
    g.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
