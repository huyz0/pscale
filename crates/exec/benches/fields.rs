//! Fields read of `jsonb` documents of a table, per row: `fields` reads those alone, `whole` has the
//! same query count the documents too, so that they are read whole. `fields` must not be slower.

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use pscale_exec::expr::{AggExpr, AggFunc, Expr};
use pscale_exec::func::Func;
use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::run_query;
use pscale_exec::plan::{PhysicalPlan, Query, TableRef};
use pscale_exec::scalar::eval::Env;
use pscale_exec::testgen::source::MemSource;
use pscale_exec::types::jsonb::{Builder, Item, Shape};
use pscale_exec::types::{Datum, Field, SqlType};

const ROWS: usize = 50_000;

fn table() -> TableRef {
    TableRef {
        alias: None,
        id: 1,
        name: "t".into(),
        columns: vec![Field::new("d", SqlType::JSONB, true)],
        primary_key: vec![],
        short: None,
        scan: 0,
        heap: 0,
    }
}

/// Documents of `n` pairs, or elements, with strings.
fn source(shape: Shape, n: usize) -> MemSource {
    let row = |r: usize| {
        let mut b = Builder::new(None);
        b.begin(shape).unwrap();
        for i in 0..n {
            if shape == Shape::Object {
                b.copy(Item::string(format!("name{i}").as_bytes())).unwrap();
            }
            b.copy(Item::string(format!("{}", r * 7919 % 100_003).as_bytes()))
                .unwrap();
        }
        b.end();
        vec![b.build().unwrap()]
    };
    let mut src = MemSource::new();
    src.insert(&table(), &(0..ROWS).map(row).collect::<Vec<_>>())
        .unwrap();
    src
}

/// `count(d ->> 'name0'), ..` over the first `fields` of them, and `count(d)`.
fn query(fields: usize, whole: bool) -> Query {
    let of = |i: usize| Expr::Func {
        func: Func::by_oid(3214).unwrap(),
        args: vec![
            Expr::col(0),
            Expr::lit(Datum::Text(format!("name{i}").into())),
        ],
    };
    let mut args: Vec<Expr> = (0..fields).map(of).collect();
    args.extend(whole.then(|| Expr::col(0)));
    let count = |e| (AggExpr::new(AggFunc::Count, Some(e)), "n".into());
    Query {
        init: vec![],
        root: PhysicalPlan::HashAggregate {
            input: Box::new(PhysicalPlan::SeqScan {
                table: table(),
                projection: vec![0],
                filter: None,
            }),
            group_by: vec![],
            aggs: args.into_iter().map(count).collect(),
        },
    }
}

fn fields(c: &mut Criterion) {
    let mut g = c.benchmark_group("fields");
    g.throughput(Throughput::Elements(ROWS as u64));
    let object = Shape::Object;
    let of = [
        (object, 1, 1),
        (object, 2, 1),
        (object, 4, 1),
        (object, 6, 1),
        (object, 8, 1),
        (object, 8, 3),
        (object, 8, 8),
        (object, 16, 1),
        (object, 16, 6),
        (object, 16, 10),
        (object, 16, 16),
        (object, 60, 1),
        (object, 60, 16),
        (Shape::Array, 1, 1),
        (Shape::Array, 8, 1),
    ];
    for (shape, pairs, read) in of {
        let src = source(shape, pairs);
        for (way, whole) in [("fields", false), ("whole", true)] {
            let q = query(read, whole);
            let id = BenchmarkId::new(way, format!("{read} of {pairs}, {shape:?}"));
            g.bench_function(id, |b| {
                let budget = MemoryBudget::new(1 << 30);
                b.iter(|| run_query(&q, &budget, Env::default(), &src).unwrap());
            });
        }
    }
}

criterion_group!(benches, fields);
criterion_main!(benches);
