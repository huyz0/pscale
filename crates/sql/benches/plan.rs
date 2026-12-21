//! Benchmarks of the SQL front's hot path: parse and bind of `pgbench -S`'s statement, of a
//! three-way join with aggregation, and of a 12-way join, then the same through the planner.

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
    // A plan-cache miss: parse, bind and plan, as Postgres's parse, analyse and plan.
    for (name, sql) in [
        ("plan/point", POINT),
        ("plan/join3_agg", JOIN3_AGG),
        ("plan/join12", join12.as_str()),
    ] {
        g.bench_function(name, |b| {
            b.iter(|| {
                let bound = bind_sql(&catalog, &settings, black_box(sql), &[]).expect("bind");
                black_box(pscale_sql::plan::plan(&bound).expect("plan"))
            })
        });
    }
    // Planning alone, from the bound statement.
    for (name, sql) in [
        ("planonly/point", POINT),
        ("planonly/join12", join12.as_str()),
    ] {
        let bound = bind_sql(&catalog, &settings, sql, &[]).expect("bind");
        g.bench_function(name, |b| {
            b.iter(|| black_box(pscale_sql::plan::plan(black_box(&bound)).expect("plan")))
        });
    }
    g.finish();
}

/// `PSCALE_SQL_LOOP=<name>:<n>` runs one statement's parse, bind and plan `n` times and
/// nothing else, for instruction counts under callgrind (`n` = 0 measures the setup alone).
fn loop_mode(spec: &str) {
    let (name, n) = spec.split_once(':').expect("PSCALE_SQL_LOOP=<name>:<n>");
    let n: usize = n.parse().expect("a count");
    let catalog = schema();
    let settings = Settings::default();
    let join12 = join12();
    let sql = match name {
        "point" => POINT,
        "join3_agg" => JOIN3_AGG,
        "join12" => join12.as_str(),
        other => panic!("no statement {other}"),
    };
    for _ in 0..n {
        let bound = bind_sql(&catalog, &settings, black_box(sql), &[]).expect("bind");
        black_box(pscale_sql::plan::plan(&bound).expect("plan"));
    }
}

/// Runs every benchmark of the crate.
pub fn benches() {
    if let Ok(spec) = std::env::var("PSCALE_SQL_LOOP") {
        loop_mode(&spec);
        return;
    }
    let mut c = Criterion::default().configure_from_args();
    front_benches(&mut c);
}

criterion_main!(benches);
