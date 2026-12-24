//! The text of 1,024 floats: random bit patterns, prices with two
//! decimals, integers, and numbers between -1 and 1 with four decimals and with all.
//! Postgres's `float8out` over the same values is the baseline.

use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use pscale_float::{FLOAT_LEN, float4_out, float8_out};

fn values() -> [(&'static str, Vec<f64>); 5] {
    let mut x = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let random = (0..1024)
        .map(|_| f64::from_bits(next() & !(1 << 62)))
        .collect();
    let price = (0..1024)
        .map(|_| (next() % 1_000_000) as f64 / 100.0)
        .collect();
    let int = (0..1024).map(|_| (next() % 1_000_000) as f64).collect();
    let four = (0..1024)
        .map(|_| (next() % 20_001) as f64 / 10_000.0 - 1.0)
        .collect();
    let unit = (0..1024)
        .map(|_| next() as f64 / u64::MAX as f64 * 2.0 - 1.0)
        .collect();
    [
        ("unit", unit),
        ("random", random),
        ("price", price),
        ("int", int),
        ("four", four),
    ]
}

fn bench(c: &mut Criterion) {
    let mut g = c.benchmark_group("float");
    g.throughput(Throughput::Elements(1024));
    for (name, v) in values() {
        g.bench_function(format!("float8_{name}"), |b| {
            b.iter(|| {
                v.iter()
                    .map(|x| float8_out(black_box(*x), &mut [0; FLOAT_LEN]).len())
                    .sum::<usize>()
            });
        });
        let v: Vec<f32> = v.iter().map(|x| *x as f32).collect();
        g.bench_function(format!("float4_{name}"), |b| {
            b.iter(|| {
                v.iter()
                    .map(|x| float4_out(black_box(*x), &mut [0; FLOAT_LEN]).len())
                    .sum::<usize>()
            });
        });
    }
    g.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
