//! What it costs to read the system tables of a database of a thousand tables: one row by its key,
//! the columns of one table, and all of `pg_class` and `pg_constraint`.

#[path = "../tests/support/mod.rs"]
mod support;

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::{KeyEnd, RowCursor};
use pscale_exec::types::Datum;
use pscale_sql::plan::table_ref;
use pscale_syscat::{Directory, Reader, table};

fn count(mut c: Box<dyn RowCursor + Send>) -> usize {
    let mut n = 0;
    while let Some(row) = c.next_row().expect("a row") {
        black_box(row);
        n += 1;
    }
    n
}

fn tables(c: &mut Criterion) {
    let (catalog, directory) = (support::catalog(1_000), Directory::new("db", "ann"));
    let budget = MemoryBudget::new(1 << 28);
    let reader = Reader {
        catalog: &catalog,
        directory: &directory,
        db: 5,
        budget: &budget,
    };
    let system = |name: &str| {
        let def = table("pg_catalog", name).expect("it is there");
        table_ref(&def).expect("a table")
    };
    let mut group = c.benchmark_group("tables");
    // A table of the database's own, and what every database has.
    let (class, types) = (system("pg_class"), system("pg_type"));
    for (name, t, oid) in [("own", &class, 17_884), ("recorded", &types, 23)] {
        let key = [Datum::Oid(oid)];
        group.bench_function(format!("by_oid/{name}"), |b| {
            let mut row = Vec::new();
            b.iter(|| assert!(reader.get(t, black_box(&key), &mut row).expect("read")));
        });
    }
    let columns = system("pg_attribute");
    group.bench_function("columns_of_a_table", |b| {
        b.iter(|| {
            let of = [Datum::Oid(17_884)];
            let end = |inclusive| {
                Some(KeyEnd {
                    values: black_box(&of),
                    inclusive,
                })
            };
            let found = reader.range(&columns, end(true), end(true));
            assert!(count(found.expect("read")) >= 4);
        });
    });
    group.bench_function("scan/pg_class", |b| {
        b.iter(|| assert!(count(reader.scan(&class).expect("read")) > 3_000));
    });
    let constraints = system("pg_constraint");
    group.bench_function("scan/pg_constraint", |b| {
        b.iter(|| assert!(count(reader.scan(&constraints).expect("read")) > 2_000));
    });
    group.finish();
}

criterion_group!(benches, tables);
criterion_main!(benches);
