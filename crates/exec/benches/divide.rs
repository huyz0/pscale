//! The partition of a row, per row, with the allocations it may make: none.

use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use pscale_exec::divide::{Share, Shares, hash};
use pscale_exec::types::{Datum, Numeric};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<std::alloc::System> = &INSTRUMENTED_SYSTEM;

const ROWS: usize = 1_000;

fn bench(c: &mut Criterion) {
    let shares = (0..64).map(|remainder| Share {
        modulus: 64,
        remainder,
    });
    let shares = Shares::new(shares.collect());
    type Key = fn(usize) -> Vec<Datum>;
    let keys: [(&str, Key); 4] = [
        ("int8", |i| vec![Datum::Int8(i as i64 * 7919)]),
        ("text_20", |i| {
            vec![Datum::Text(format!("customer-{i:011}").into())]
        }),
        ("numeric", |i| {
            vec![Datum::Numeric(Numeric::from_i64(i as i64 * 7919))]
        }),
        ("int8_uuid", |i| {
            let id = (i as u128).wrapping_mul(0x9e37_79b9_7f4a_7c15_f39c_c060_5ced_c835);
            vec![Datum::Int8(i as i64), Datum::Uuid(id.to_be_bytes())]
        }),
    ];
    let mut g = c.benchmark_group("divide");
    g.throughput(Throughput::Elements(ROWS as u64));
    for (name, key) in keys {
        let rows: Vec<Vec<Datum>> = (0..ROWS).map(key).collect();
        let all = |rows: &[Vec<Datum>]| -> usize {
            let one = |r: &Vec<Datum>| shares.find(hash(r).unwrap()).unwrap();
            rows.iter().map(one).sum()
        };
        let region = Region::new(GLOBAL);
        black_box(all(&rows));
        assert_eq!(region.change().allocations, 0, "{name}");
        g.bench_function(name, |b| b.iter(|| all(black_box(&rows))));
    }
    g.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
