//! What it costs to read and write the names of objects.

use std::hint::black_box;
use std::sync::Arc;

use criterion::{Criterion, criterion_group, criterion_main};
use pscale_exec::scalar::regs::Names;
use pscale_exec::types::TypeKind;
use pscale_syscat::{Directory, Path};

fn names(c: &mut Criterion) {
    let directory = Arc::new(Directory::new("db", "ann"));
    let path = Path::new(directory, &["ann".to_string(), "public".to_string()]);
    let mut group = c.benchmark_group("names");
    for (kind, name) in [
        (TypeKind::Regclass, "pg_class"),
        (TypeKind::Regtype, "timestamp with time zone"),
        (TypeKind::Regtype, "oidvector"),
        (TypeKind::Regprocedure, "abs(integer)"),
    ] {
        let oid = path.find(kind, name).expect("it is there");
        group.bench_function(format!("find/{name}"), |b| {
            b.iter(|| path.find(kind, black_box(name)));
        });
        let mut out = String::new();
        group.bench_function(format!("name/{name}"), |b| {
            b.iter(|| {
                out.clear();
                path.name(kind, black_box(oid), &mut out)
            });
        });
    }
    group.finish();
}

criterion_group!(benches, names);
criterion_main!(benches);
