//! What a fragment's rows cost on their way between two nodes: written as bytes and read again, a batch at a
//! time, with the allocations that this may make: some for a column and none for a row.

use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use pscale_exec::batch::{Batch, Column, code};
use pscale_exec::types::{Datum, Field, Numeric, SqlType};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<std::alloc::System> = &INSTRUMENTED_SYSTEM;

const ROWS: usize = 1_024;

fn batch(types: &[SqlType], rows: usize, nulls: bool) -> (Vec<Field>, Batch) {
    let value = |ty: SqlType, i: usize| match ty {
        _ if nulls && i.is_multiple_of(7) => Datum::Null,
        SqlType::INT4 => Datum::Int4(i as i32 * 7919),
        SqlType::INT8 => Datum::Int8(i as i64 * 7919),
        SqlType::NUMERIC => Datum::Numeric(Numeric::from_i64(i as i64 * 7919)),
        _ => Datum::Text(format!("some text and {i:06}").into()),
    };
    let column = |ty: &SqlType| {
        let values: Vec<Datum> = (0..rows).map(|i| value(*ty, i)).collect();
        Column::from_datums(*ty, &values).unwrap()
    };
    let schema = types.iter().map(|ty| Field::new("c", *ty, true)).collect();
    (schema, Batch::new(types.iter().map(column).collect(), rows))
}

fn bench(c: &mut Criterion) {
    let shapes: [(&str, &[SqlType], bool); 5] = [
        ("int8", &[SqlType::INT8], false),
        ("int8_nulls", &[SqlType::INT8], true),
        ("numeric", &[SqlType::NUMERIC], false),
        ("text_20", &[SqlType::TEXT], false),
        (
            "row_of_4",
            &[SqlType::INT4, SqlType::INT4, SqlType::INT8, SqlType::TEXT],
            false,
        ),
    ];
    let mut g = c.benchmark_group("fragment");
    g.throughput(Throughput::Elements(ROWS as u64));
    for (name, types, nulls) in shapes {
        let mut out = Vec::with_capacity(1 << 20);
        let mut there_and_back = |schema: &[Field], b: &Batch| {
            out.clear();
            code::put(b, &mut out);
            code::take(&mut out.as_slice(), schema).unwrap().rows()
        };
        let mut allocations = [ROWS / 8, ROWS].map(|rows| {
            let (schema, b) = batch(types, rows, nulls);
            let region = Region::new(GLOBAL);
            assert_eq!(black_box(there_and_back(&schema, &b)), rows);
            region.change().allocations
        });
        allocations.sort_unstable();
        assert_eq!(allocations[0], allocations[1], "{name}");
        assert!(
            allocations[1] <= 2 + 3 * types.len(),
            "{name}: {allocations:?}"
        );
        let (schema, b) = batch(types, ROWS, nulls);
        g.bench_function(name, |bench| {
            bench.iter(|| there_and_back(&schema, black_box(&b)));
        });
    }
    g.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
