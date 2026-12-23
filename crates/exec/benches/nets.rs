//! Functions of network addresses, per row, against Postgres
//! (`scripts/exec-funcs-vs-pg.sh`), with the allocations each may make.

use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use pscale_exec::batch::{BATCH_ROWS, Batch, Column, Sel};
use pscale_exec::eval::eval;
use pscale_exec::expr::{BinaryOp, Expr, Func};
use pscale_exec::scalar::eval::Env;
use pscale_exec::types::{Datum, SqlType, TypeKind};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<std::alloc::System> = &INSTRUMENTED_SYSTEM;

fn value(s: &str, kind: TypeKind) -> Datum {
    let e = Expr::Cast {
        arg: Expr::lit(Datum::Text(s.into())).into(),
        to: SqlType::of(kind),
    };
    let one = Batch::new(vec![], 1);
    let v = eval(&e, &one, Sel::All(1), &Env::default()).unwrap();
    let c = v.into_column(1, Sel::All(1), &Env::default()).unwrap();
    c.datum(0)
}

fn f(oid: u32, args: Vec<Expr>) -> Expr {
    let func = Func::by_oid(oid).unwrap();
    Expr::Func { func, args }
}

fn cast(column: usize, kind: TypeKind) -> Expr {
    Expr::Cast {
        arg: Expr::Column(column).into(),
        to: SqlType::of(kind),
    }
}

fn bench(c: &mut Criterion) {
    use TypeKind::{Inet, Macaddr, Text};
    // The script's columns `a`, `a6`, `m`, and those as texts.
    let texts = [
        |n: usize| format!("10.{}.{}.{}/24", n >> 16, n >> 8 & 255, n & 255),
        |n: usize| format!("2001:db8:{:x}::{:x}", n % 65536, n / 7),
        |n: usize| {
            let m = format!("{:012x}", n * 2_654_435_761 % (1 << 48));
            let pairs: Vec<&str> = (0..6).map(|i| &m[2 * i..2 * i + 2]).collect();
            pairs.join(":")
        },
    ];
    let column = |i: usize, kind: TypeKind| {
        let texts = (0..BATCH_ROWS).map(|r| texts[i](r * 7919 % 100_003));
        let rows: Vec<Datum> = texts.map(|t| value(&t, kind)).collect();
        Column::from_datums(SqlType::of(kind), &rows).unwrap()
    };
    let columns = [
        (0, Inet),
        (1, Inet),
        (2, Macaddr),
        (0, Text),
        (1, Text),
        (2, Text),
    ];
    let b = Batch::new(
        columns.iter().map(|(i, k)| column(*i, *k)).collect(),
        BATCH_ROWS,
    );
    let col = Expr::Column;
    let net = |s: &str| Expr::lit(value(s, Inet));
    let cases = [
        ("inet_out", f(730, vec![col(0)])),
        ("inet6_out", f(730, vec![col(1)])),
        ("inet_in", cast(3, Inet)),
        ("inet6_in", cast(4, Inet)),
        ("inet_host", f(699, vec![col(0)])),
        ("inet_network", f(683, vec![col(0)])),
        ("inet_within", f(927, vec![col(0), net("10.1.0.0/16")])),
        (
            "inet_add",
            f(2630, vec![col(0), Expr::lit(Datum::Int8(77))]),
        ),
        (
            "inet_masklen",
            f(605, vec![col(0), Expr::lit(Datum::Int4(16))]),
        ),
        ("inet_lt", col(0).binary(BinaryOp::Lt, net("10.1.0.0/16"))),
        ("mac_out", cast(2, Text)),
        ("mac_in", cast(5, Macaddr)),
        ("mac_trunc", f(753, vec![col(2)])),
    ];
    let mut g = c.benchmark_group("funcs");
    g.throughput(Throughput::Elements(BATCH_ROWS as u64));
    for (name, e) in &cases {
        let run = || black_box(eval(e, &b, Sel::All(b.len), &Env::default()).unwrap());
        run();
        // The columns, whatever the rows.
        let region = Region::new(GLOBAL);
        (0..100).for_each(|_| drop(run()));
        let per = region.change().allocations as f64 / 100.0;
        assert!(per <= 24.0, "{name} allocated {per} times per batch");
        g.bench_function(*name, |x| x.iter(run));
    }
    g.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
