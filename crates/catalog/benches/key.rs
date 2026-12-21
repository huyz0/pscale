//! Keys as an insert and a point read build them: time per key, and no allocation once the
//! buffer is warm.

use std::alloc::System;
use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use pscale_catalog::key;
use pscale_exec::types::{Datum, Numeric, TypeKind};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

fn bench(c: &mut Criterion) {
    let price = Numeric {
        mantissa: 1_234_567,
        scale: 2,
    };
    let cases: [(&str, Vec<Datum>); 3] = [
        ("int8", vec![Datum::Int8(123_456)]),
        (
            "int4_text",
            vec![Datum::Int4(7), Datum::Text("customer-000123".into())],
        ),
        ("numeric", vec![Datum::Numeric(price)]),
    ];
    let mut out = Vec::with_capacity(64);
    for (name, values) in &cases {
        let mut encode = || {
            key::begin(&mut out, 2, 7, 0);
            for v in values {
                key::push(&mut out, black_box(v)).unwrap();
            }
            black_box(out.len())
        };
        let region = Region::new(GLOBAL);
        encode();
        assert_eq!(region.change().allocations, 0, "{name} allocates");
        c.bench_function(&format!("key/{name}"), |b| b.iter(&mut encode));
    }
    key::begin(&mut out, 2, 7, 0);
    key::push(&mut out, &cases[2].1[0]).unwrap();
    c.bench_function("key/take_numeric", |b| {
        b.iter(|| key::take(TypeKind::Numeric, black_box(&out[key::PREFIX..])).unwrap());
    });
}

criterion_group!(benches, bench);
criterion_main!(benches);
