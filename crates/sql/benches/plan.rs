//! Benchmarks of the SQL front's hot path: parse and bind of `pgbench -S`'s statement, of a
//! three-way join with aggregation, and of a 12-way join, then the same through the planner.

use std::hint::black_box;
use std::io::Write as _;

use std::alloc::{GlobalAlloc, Layout};
use std::sync::atomic::{AtomicU64, Ordering};

use criterion::{Criterion, criterion_main};
use pscale_exec::scalar::eval::Env;
use pscale_sql::cache::{CacheKey, PlanCache};
use pscale_sql::plan::PlanSettings;
use pscale_sql::{Catalog, MemCatalog, Settings, bind_sql};

/// Counts heap allocations, so a benchmark can report them per operation, over jemalloc: the
/// node's allocator (OQ-56), so the numbers are the ones a node pays.
struct Counting;

static ALLOCS: AtomicU64 = AtomicU64::new(0);
static JEMALLOC: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

// SAFETY: forwards every call to jemalloc unchanged; only counts.
#[allow(unsafe_code)]
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: the caller's contract is the allocator's.
        unsafe { JEMALLOC.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        // SAFETY: as above.
        unsafe { JEMALLOC.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: as above.
        unsafe { JEMALLOC.realloc(p, l, n) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn key(c: &MemCatalog) -> CacheKey {
    CacheKey {
        database: 1,
        catalog_version: c.version(),
        search_path: vec!["public".into()],
        role: 10,
        row_security: true,
        standard_conforming_strings: true,
        plan: PlanSettings::default(),
    }
}

const ENV: Env<'static> = Env {
    params: &[],
    init: pscale_exec::scalar::eval::Init::Values(&[]),
    date_style: pscale_exec::scalar::datetime::DateStyle {
        output: pscale_exec::scalar::datetime::DateOutput::Iso,
        order: pscale_exec::scalar::datetime::DateOrder::Mdy,
    },
    now: None,
};

/// `pgbench -S`'s statement with 1,024 different literals, as `-M simple` sends it.
fn points() -> Vec<String> {
    (0..1024)
        .map(|i| {
            format!(
                "SELECT abalance FROM pgbench_accounts WHERE aid = {}",
                48_213 + i * 7
            )
        })
        .collect()
}

/// `pgbench -S`'s statement, with a literal for its parameter.
const POINT: &str = "SELECT abalance FROM pgbench_accounts WHERE aid = 48213";

/// `n` texts of the point query, each with its own column alias.
fn aliased(n: usize) -> Vec<String> {
    (0..n)
        .map(|i| format!("SELECT abalance AS c{i} FROM pgbench_accounts WHERE aid = 48213"))
        .collect()
}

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
    // A plan-cache hit on the normalised entry: a new literal each time (AC-51).
    let points = points();
    let mut cache = PlanCache::new(1 << 20);
    let k = key(&catalog);
    cache
        .plan(&catalog, &settings, &k, POINT, &ENV)
        .expect("warm");
    let mut i = 0usize;
    g.bench_function("plan/hit_point", |b| {
        b.iter(|| {
            i = (i + 1) % points.len();
            black_box(
                cache
                    .plan(&catalog, &settings, &k, black_box(&points[i]), &ENV)
                    .expect("hit"),
            )
        })
    });
    // Misses on a long-lived cache that evicts: the steady state of a cache too small for
    // its workload.
    let texts = aliased(100_000);
    let mut steady = PlanCache::new(1 << 20);
    let mut i = 0;
    g.bench_function("plan/miss_point_steady", |b| {
        b.iter(|| {
            i = (i + 1) % texts.len();
            black_box(
                steady
                    .plan(&catalog, &settings, &k, black_box(&texts[i]), &ENV)
                    .expect("miss"),
            )
        })
    });
    // A miss through the cache: parse, bind, generic plan and insert.
    for (name, sql) in [
        ("plan/miss_point", POINT),
        ("plan/miss_join3_agg", JOIN3_AGG),
    ] {
        g.bench_function(name, |b| {
            b.iter(|| {
                let mut cache = PlanCache::new(1 << 20);
                black_box(
                    cache
                        .plan(&catalog, &settings, &k, black_box(sql), &ENV)
                        .expect("miss"),
                )
            })
        });
    }
    g.finish();
    // Counted on the hit benchmark's cache, whose normalised entry every point hits.
    let before = ALLOCS.load(Ordering::Relaxed);
    for p in &points {
        black_box(cache.plan(&catalog, &settings, &k, p, &ENV).expect("hit"));
    }
    let per = (ALLOCS.load(Ordering::Relaxed) - before) as f64 / points.len() as f64;
    let _ = writeln!(
        std::io::stderr(),
        "plan/hit_point: {per:.1} heap allocations per hit"
    );
}

/// `PSCALE_SQL_LOOP=<name>:<n>` runs one statement's parse, bind and plan `n` times and
/// nothing else, for instruction counts under callgrind (`n` = 0 measures the setup alone).
fn loop_mode(spec: &str) {
    let (name, n) = spec.split_once(':').expect("PSCALE_SQL_LOOP=<name>:<n>");
    let n: usize = n.parse().expect("a count");
    let catalog = schema();
    let settings = Settings::default();
    let join12 = join12();
    if name == "miss" {
        let k = key(&catalog);
        for _ in 0..n {
            let mut cache = PlanCache::new(1 << 20);
            black_box(
                cache
                    .plan(&catalog, &settings, &k, black_box(POINT), &ENV)
                    .expect("miss"),
            );
        }
        return;
    }
    if name == "steady" {
        // Misses on a long-lived cache, evicting once full: the same point query aliased
        // differently each time, so neither tier hits. The texts are made for any `n` alike.
        let texts = aliased(2_000);
        let k = key(&catalog);
        let mut cache = PlanCache::new(1 << 20);
        for i in 0..n {
            black_box(
                cache
                    .plan(
                        &catalog,
                        &settings,
                        &k,
                        black_box(&texts[i % texts.len()]),
                        &ENV,
                    )
                    .expect("miss"),
            );
        }
        return;
    }
    if name == "hit" {
        let points = points();
        let mut cache = PlanCache::new(1 << 20);
        let k = key(&catalog);
        cache
            .plan(&catalog, &settings, &k, POINT, &ENV)
            .expect("warm");
        for i in 0..n {
            let p = &points[i % points.len()];
            black_box(
                cache
                    .plan(&catalog, &settings, &k, black_box(p), &ENV)
                    .expect("hit"),
            );
        }
        return;
    }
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
