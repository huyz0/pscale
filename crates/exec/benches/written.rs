//! Rows of a query's columns made into what a table stores: `columns` copies each value there
//! ([`Writer::copy`]), `values` goes by way of a list of values, as a write that looks at them must.
//! `columns` must not be slower.

use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use pscale_exec::batch::{Batch, Column};
use pscale_exec::row::{Writer, encode};
use pscale_exec::types::{Datum, Field, Numeric, SqlType, TypeKind};

const ROWS: i32 = 1_000;

fn written(c: &mut Criterion) {
    let types = [
        SqlType::INT4,
        SqlType::INT4,
        SqlType::of(TypeKind::Numeric),
        SqlType::of(TypeKind::Text),
        SqlType::of(TypeKind::Timestamp),
    ];
    let schema: Vec<Field> = types.iter().map(|t| Field::new("c", *t, true)).collect();
    let mut columns: Vec<Column> = { types.iter() }
        .map(|t| Column::with_capacity(*t, ROWS as usize).unwrap())
        .collect();
    for i in 0..ROWS {
        let values = [
            Datum::Int4(i),
            Datum::Int4(i % 7),
            Datum::Numeric(Numeric {
                mantissa: i.into(),
                scale: 2,
            }),
            Datum::Text(format!("some text {i}").into()),
            Datum::Timestamp(i64::from(i) * 60_000_000),
        ];
        for (c, v) in columns.iter_mut().zip(&values) {
            c.push(v).unwrap();
        }
    }
    let batch = Batch::new(columns, ROWS as usize);
    let mut g = c.benchmark_group("written/five_columns");
    g.throughput(Throughput::Elements(ROWS as u64));
    let mut writer = Writer::default();
    g.bench_function("columns", |b| {
        b.iter(|| {
            for i in 0..batch.rows() {
                writer.begin(batch.columns.len()).unwrap();
                for (at, c) in batch.columns.iter().enumerate() {
                    writer.copy(at, c, i).unwrap();
                }
                black_box(writer.bytes());
            }
        });
    });
    let (mut row, mut out) = (Vec::new(), Vec::new());
    g.bench_function("values", |b| {
        b.iter(|| {
            for i in 0..batch.rows() {
                batch.row_into(i, |_| true, &mut row);
                out.clear();
                encode(&row, &schema, &mut out).unwrap();
                black_box(&out);
            }
        });
    });
}

criterion_group!(benches, written);
criterion_main!(benches);
