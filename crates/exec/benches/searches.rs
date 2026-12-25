//! The functions of text search, per row, against Postgres
//! (`scripts/exec-funcs-vs-pg.sh`), with the allocations each may make.

use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use pscale_exec::batch::{BATCH_ROWS, Batch, Column, Sel};
use pscale_exec::eval::eval;
use pscale_exec::expr::{BinaryOp, Expr, Func};
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::search::{Configuration, Language, config_oid};
use pscale_exec::types::{Datum, SqlType, TypeKind};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<std::alloc::System> = &INSTRUMENTED_SYSTEM;

fn bench(c: &mut Criterion) {
    let of = SqlType::of;
    let (vector, query) = (of(TypeKind::Tsvector), of(TypeKind::Tsquery));
    let column = |of: &dyn Fn(usize) -> String| {
        let rows = (0..BATCH_ROWS).map(|r| Datum::Text(of(r * 7919 % 100_003).into()));
        Column::from_datums(SqlType::TEXT, &rows.collect::<Vec<_>>()).unwrap()
    };
    // The script's columns `doc`, `nl` and `sqt`.
    let doc = column(&|n| {
        format!(
            "Row {n} of the running databases stores indexed documents about searching rows \
             quickly, while the merchants of harbour {} were worried that their warehouses \
             would stand empty",
            n % 97
        )
    });
    let long = column(&|n| format!("{}{n}", "pg_index_é".repeat(7)));
    let asked = column(&|n| format!("word_{n} & (databas | !search) <-> index:*A"));
    let col = Expr::Column;
    let f = |oid: u32, args: Vec<Expr>| Expr::Func {
        func: Func::by_oid(oid).unwrap(),
        args,
    };
    let english = i64::from(config_oid(Configuration::Of(Language::English)));
    let english = || Expr::lit(Datum::Word(TypeKind::Regconfig, english));
    let (env, all) = (Env::default(), Sel::All(BATCH_ROWS));
    let texts = Batch::new(vec![doc.clone(), asked.clone()], BATCH_ROWS);
    let make = |e: &Expr| {
        let v = eval(e, &texts, all, &env).unwrap();
        v.into_column(BATCH_ROWS, all, &env).unwrap()
    };
    let vectors = make(&f(3745, vec![english(), col(0)]));
    let queries = make(&col(1).cast(query));
    let printed = make(&f(3745, vec![english(), col(0)]).cast(SqlType::TEXT));
    let columns = vec![doc, long, vectors, printed, queries, asked];
    let b = Batch::new(columns, BATCH_ROWS);
    let lit = |s: &str, ty| {
        let e = Expr::lit(Datum::Text(s.into())).cast(ty);
        let value = make(&e).datum(0);
        Expr::Literal { value, ty }
    };
    let matches = |q: &str| f(3634, vec![col(2), lit(q, query)]);
    let options = "MaxFragments=2, MaxWords=8, MinWords=3";
    let headline = |more: Vec<Expr>| {
        let mut args = vec![english(), col(0), lit("databas & search", query)];
        args.extend(more);
        args
    };
    let cases = [
        ("tsv_vector", f(3745, vec![english(), col(0)])),
        ("tsv_query", f(3747, vec![english(), col(1)])),
        ("tsv_match", matches("databas & search")),
        ("tsv_match_none", matches("zebra | apple")),
        ("tsv_match_phrase", matches("index <-> document")),
        ("tsv_match_prefix", matches("wareh:*")),
        (
            "tsv_match_text",
            f(3761, vec![col(0), lit("search", query)]),
        ),
        (
            "tsv_rank",
            f(3706, vec![col(2), lit("databas & search", query)]),
        ),
        (
            "tsv_rank_cd",
            f(3710, vec![col(2), lit("databas & search", query)]),
        ),
        ("tsv_out", col(2).cast(SqlType::TEXT)),
        ("tsv_in", col(3).cast(vector)),
        ("tsv_concat", f(3625, vec![col(2), col(2)])),
        ("tsv_strip", f(3623, vec![col(2)])),
        (
            "tsv_weight",
            f(
                3624,
                vec![col(2), Expr::lit(Datum::Word(TypeKind::Char, 65))],
            ),
        ),
        ("tsv_length", f(3711, vec![col(2)])),
        ("tsv_eq", col(2).binary(BinaryOp::Eq, col(2))),
        ("tsv_array", f(3326, vec![col(2)])),
        ("tsq_out", col(4).cast(SqlType::TEXT)),
        ("tsq_in", col(5).cast(query)),
        ("tsq_and", f(3669, vec![col(4), lit("row", query)])),
        (
            "tsq_rewrite",
            f(
                3684,
                vec![col(4), lit("databas", query), lit("databas | store", query)],
            ),
        ),
        ("tsv_headline", f(3744, headline(vec![]))),
        (
            "tsv_fragments",
            f(3743, headline(vec![Expr::lit(Datum::Text(options.into()))])),
        ),
    ];
    let mut g = c.benchmark_group("funcs");
    g.throughput(Throughput::Elements(BATCH_ROWS as u64));
    for (name, e) in &cases {
        let run = || black_box(eval(e, &b, all, &env).unwrap());
        run();
        // The columns and what is read into, whatever the rows.
        let region = Region::new(GLOBAL);
        (0..20).for_each(|_| drop(run()));
        let per = region.change().allocations as f64 / 20.0;
        // Those that read a query or a vector make lists of its parts.
        let most = match *name {
            "tsq_rewrite" => 25.0,
            "tsv_rank_cd" | "tsv_headline" | "tsv_fragments" => 10.0,
            "tsv_query" | "tsv_in" | "tsq_in" => 8.0,
            "tsv_match_text" | "tsv_array" | "tsq_out" | "tsq_and" => 4.0,
            _ => 0.0,
        };
        let most = most * BATCH_ROWS as f64 + 64.0;
        assert!(per <= most, "{name} allocated {per} times per batch");
        g.bench_function(*name, |x| x.iter(run));
    }
    g.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
