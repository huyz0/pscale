//! Benchmarks of the SQL front's hot path: parse and bind of `pgbench -S`'s statement, of a
//! three-way join with aggregation, and of a 12-way join.

use std::hint::black_box;

use criterion::{Criterion, criterion_main};
use pscale_sql::{MemCatalog, Settings, bind_sql};

/// `pgbench -S`'s statement, with a literal for its parameter.
const POINT: &str = "SELECT abalance FROM pgbench_accounts WHERE aid = 48213";

const JOIN3_AGG: &str = "SELECT b.bid, count(*), sum(a.abalance) FROM pgbench_accounts a \
    JOIN pgbench_branches b ON a.bid = b.bid JOIN pgbench_tellers t ON t.bid = b.bid \
    WHERE a.aid < 1000 GROUP BY b.bid ORDER BY 2 DESC LIMIT 10";

fn schema() -> MemCatalog {
    let mut c = MemCatalog::new();
    c.apply_ddl(
        "CREATE TABLE pgbench_accounts (aid int PRIMARY KEY, bid int, abalance int, filler char(84));
         CREATE TABLE pgbench_branches (bid int PRIMARY KEY, bbalance int, filler char(88));
         CREATE TABLE pgbench_tellers (tid int PRIMARY KEY, bid int, tbalance int, filler char(84));
         CREATE TABLE r (id int PRIMARY KEY, next int, v text);",
    )
    .expect("schema");
    c
}

/// Twelve copies of `r`, each joined to the one before on `next = id`.
fn join12() -> String {
    let mut sql = String::from("SELECT r0.v FROM r r0");
    for i in 1..12 {
        sql.push_str(&format!(" JOIN r r{i} ON r{}.next = r{i}.id", i - 1));
    }
    sql
}

fn front_benches(c: &mut Criterion) {
    let catalog = schema();
    let settings = Settings::default();
    let join12 = join12();
    let mut g = c.benchmark_group("front");
    g.bench_function("parse/point", |b| {
        b.iter(|| black_box(pscale_sql::parse::parse(black_box(POINT), true).expect("parse")))
    });
    for (name, sql) in [
        ("bind/point", POINT),
        ("bind/join3_agg", JOIN3_AGG),
        ("bind/join12", join12.as_str()),
    ] {
        g.bench_function(name, |b| {
            b.iter(|| black_box(bind_sql(&catalog, &settings, black_box(sql), &[]).expect("bind")))
        });
    }
    g.finish();
}

/// Runs every benchmark of the crate.
pub fn benches() {
    let mut c = Criterion::default().configure_from_args();
    front_benches(&mut c);
}

criterion_main!(benches);
