//! Grouped and plain aggregates against Postgres 17: random tables,
//! random `GROUP BY` columns and aggregates (`count`, `sum`, `avg`, `min`,
//! `max`, `bool_and`, `bool_or`, the statistics, `bit_and` and its like,
//! `any_value`, with `FILTER`), run by Postgres and by
//! the executor's `HashAggregate`. Rows are compared as sorted text (hash
//! output order is unspecified), errors by SQLSTATE. Postgres's answers
//! for seeds 0..`RECORDED` are in `fixtures/agg.tsv`, so the check runs
//! without Postgres; `PSCALE_RECORD=1` with `PSCALE_PG17` re-records
//! them. With `--ignored` and `PSCALE_PG17`, `PSCALE_FUZZ_SEEDS` more
//! seeds run live.

mod common;

use std::collections::BTreeMap;

use common::pg;
use pscale_exec::expr::{AggExpr, AggFunc, Expr};
use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::{Context, build, collect};
use pscale_exec::plan::{PhysicalPlan, TableRef};
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::ops;
use pscale_exec::testgen::source::MemSource;
use pscale_exec::testgen::{
    Rng, random_aggs, random_batch, random_ordered, random_sets, random_spreads, sql,
};
use pscale_exec::types::{Datum, Field, TypeKind};

/// Which aggregates a check is about.
#[derive(Clone, Copy, PartialEq)]
enum Set {
    /// Those for which the order of a group's rows is nothing.
    Any,
    /// Those with an order, and those that give every value.
    Ordered,
    /// Those `WITHIN GROUP`.
    Within,
}

impl Set {
    fn fixture(self) -> &'static str {
        match self {
            Set::Any => concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/agg.tsv"),
            Set::Ordered => concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/agg_ordered.tsv"
            ),
            Set::Within => concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/agg_within.tsv"),
        }
    }
}

const RECORDED: u64 = 300;
const QUERIES_PER_TABLE: usize = 4;

/// One table and its queries for a seed.
struct Table {
    schema: Vec<Field>,
    rows: Vec<Vec<Datum>>,
    queries: Vec<(Vec<Expr>, Vec<AggExpr>)>,
}

fn table(set: Set, seed: u64) -> Table {
    let mut rng = Rng::new(seed);
    let n = match seed % 10 {
        0 => 0,
        1 => 300 + rng.below(300) as usize,
        _ => rng.below(40) as usize,
    };
    let (schema, batch) = random_batch(&mut rng, n);
    let rows = (0..n).map(|i| batch.row(i)).collect();
    let queries = (0..QUERIES_PER_TABLE)
        .map(|_| {
            let keys = (0..rng.below(3))
                .map(|_| Expr::col(rng.below(schema.len() as u64) as usize))
                .collect();
            let mut keys: Vec<Expr> = keys;
            if set == Set::Ordered {
                keys.retain(|k| exact(k, &schema));
                return (keys, random_ordered(&mut rng, &schema));
            }
            if set == Set::Within {
                keys.retain(|k| exact(k, &schema));
                let aggs = random_sets(&mut rng, &schema, &keys);
                return (keys, aggs);
            }
            let mut aggs = random_aggs(&mut rng, &schema);
            aggs.extend(random_spreads(&mut rng, &schema));
            // Postgres puts a small row in the room an earlier page has left,
            // so a table of several pages is not read in the order written.
            if n > 40 {
                aggs.retain(|a: &AggExpr| a.func != AggFunc::AnyValue);
            }
            if aggs.iter().any(|a| a.distinct) {
                // Postgres sorts a group's input for `DISTINCT`, so equal
                // float and numeric values arrive in another order: which
                // of `-0` and `0` (or `1 mon` and `30 days`) a key or `min`
                // shows, and a float sum's rounding, follow that order.
                // Both answers are right; these columns stay out.
                let exact = |e: &Expr| exact(e, &schema);
                keys.retain(|k: &Expr| exact(k));
                aggs.retain(|a: &AggExpr| a.arg.as_ref().is_none_or(exact));
                // Nor is the sorted input's first value the table's.
                aggs.retain(|a: &AggExpr| a.func != AggFunc::AnyValue);
            }
            if aggs.is_empty() {
                aggs.push(AggExpr::new(AggFunc::CountStar, None));
            }
            (keys, aggs)
        })
        .collect();
    Table {
        schema,
        rows,
        queries,
    }
}

/// Whether equal values of `e` look the same.
fn exact(e: &Expr, schema: &[Field]) -> bool {
    let twofold = [
        TypeKind::Float4,
        TypeKind::Float8,
        TypeKind::Numeric,
        TypeKind::Interval,
    ];
    e.ty(schema).is_ok_and(|t| !twofold.contains(&t.kind))
}

fn query_sql(keys: &[Expr], aggs: &[AggExpr], schema: &[Field]) -> String {
    let ks: Vec<String> = keys.iter().map(|k| sql::expr(k, schema, &[])).collect();
    let cols: Vec<String> = ks
        .iter()
        .cloned()
        .chain(aggs.iter().map(|a| sql::agg(a, schema, keys)))
        .map(|c| format!("coalesce(({c})::text, '\\N')"))
        .collect();
    let mut q = format!("SELECT concat_ws('|', {}) FROM t", cols.join(", "));
    if !ks.is_empty() {
        q.push_str(&format!(" GROUP BY {}", ks.join(", ")));
    }
    q
}

/// The executor's rows as sorted text, or `ERROR <sqlstate>`, and the
/// error message.
fn ours(t: &Table, keys: &[Expr], aggs: &[AggExpr]) -> (String, String) {
    let tr = TableRef {
        alias: None,
        id: 1,
        name: "t".into(),
        columns: t.schema.clone(),
        primary_key: vec![],
        short: None,
        scan: 0,
        heap: 0,
    };
    let mut src = MemSource::new();
    src.insert(&tr, &t.rows).expect("rows encode");
    let plan = PhysicalPlan::HashAggregate {
        input: Box::new(PhysicalPlan::SeqScan {
            table: tr.clone(),
            projection: (0..t.schema.len()).collect(),
            filter: None,
        }),
        group_by: keys.iter().map(|k| (k.clone(), "k".into())).collect(),
        aggs: aggs.iter().map(|a| (a.clone(), "a".into())).collect(),
    };
    let budget = MemoryBudget::new(1 << 30);
    let cx = Context {
        env: Env::default(),
        source: &src,
        interrupt: None,
    };
    let rows = build(&plan, &budget).and_then(|mut op| collect(op.as_mut(), &cx));
    match rows {
        Err(e) => (format!("ERROR {}", e.state.code()), e.message),
        Ok(rows) => {
            let mut lines: Vec<String> = rows
                .iter()
                .map(|r| {
                    r.iter()
                        .map(|d| {
                            let mut s = String::new();
                            if d.is_null() {
                                s.push_str("\\N");
                            } else {
                                ops::to_text(d, Default::default(), &mut s);
                            }
                            s
                        })
                        .collect::<Vec<_>>()
                        .join("|")
                })
                .collect();
            lines.sort();
            (lines.join("\u{1e}"), String::new())
        }
    }
}

/// Postgres's answers, per query of each seed, in order.
fn theirs(set: Set, conn: &str, seeds: std::ops::Range<u64>) -> Vec<String> {
    let mut answers = Vec::new();
    for seed in seeds {
        let t = table(set, seed);
        let mut script = String::from(pg::RUNNER);
        script.push_str("SET extra_float_digits = 1;\n");
        // A sort moves the rows of a group about, and `any_value` with them.
        script.push_str("SET enable_sort = off;\n");
        script.push_str(&sql::table("t", &t.schema, &t.rows));
        for (i, (k, a)) in t.queries.iter().enumerate() {
            script.push_str(&format!(
                "SELECT '#{i}';\nSELECT * FROM pg_temp.run({});\n",
                pg::quote(&query_sql(k, a, &t.schema))
            ));
        }
        let out = pg::run(conn, &script);
        let mut blocks: Vec<Vec<String>> = Vec::new();
        for line in out.lines() {
            if line.starts_with('#') {
                blocks.push(Vec::new());
            } else if let Some(b) = blocks.last_mut() {
                b.push(line.to_string());
            }
        }
        assert_eq!(blocks.len(), t.queries.len(), "seed {seed}: output blocks");
        for mut b in blocks {
            match b.iter().find(|l| l.starts_with("ERROR ")) {
                Some(e) => answers.push(e.clone()),
                None => {
                    b.sort();
                    answers.push(b.join("\u{1e}"));
                }
            }
        }
    }
    answers
}

/// Differences that are not explained, after counting the explained ones.
fn compare(
    set: Set,
    seeds: std::ops::Range<u64>,
    answers: &[String],
) -> (usize, usize, Vec<String>) {
    let (mut cases, mut explained, mut diffs) = (0, 0, Vec::new());
    let mut at = 0;
    for seed in seeds {
        let t = table(set, seed);
        for (k, a) in &t.queries {
            let want = &answers[at];
            at += 1;
            cases += 1;
            let (got, message) = ours(&t, k, a);
            if &got == want {
                continue;
            }
            // The executor's numeric is an i128 (OQ-53): a sum past 38
            // digits fails where Postgres's goes on.
            if message == "value overflows numeric format" {
                explained += 1;
                continue;
            }
            diffs.push(format!(
                "seed {seed}: {}\n  postgres: {want}\n  pscale:   {got}",
                query_sql(k, a, &t.schema)
            ));
        }
    }
    (cases, explained, diffs)
}

fn esc(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('\t', "\\t")
        .replace('\n', "\\n")
}

fn unesc(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('t') => out.push('\t'),
                Some('n') => out.push('\n'),
                Some(o) => out.push(o),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[test]
fn aggregates_match_recorded_postgres() {
    recorded(Set::Any);
}

#[test]
fn ordered_aggregates_match_recorded_postgres() {
    recorded(Set::Ordered);
}

#[test]
fn aggregates_within_groups_match_recorded_postgres() {
    recorded(Set::Within);
}

fn recorded(set: Set) {
    if std::env::var("PSCALE_RECORD").is_ok_and(|v| v == "1") {
        let conn = pg::conninfo().expect("PSCALE_PG17 names a Postgres 17");
        let answers = theirs(set, &conn, 0..RECORDED);
        let mut file = String::from(
            "# Recorded from Postgres 17 by crates/exec/tests/agg_vs_pg.rs (PSCALE_RECORD=1):\n# case<TAB>sorted rows joined by U+001E, or ERROR <sqlstate>.\n",
        );
        for (i, a) in answers.iter().enumerate() {
            file.push_str(&format!("{i}\t{}\n", esc(a)));
        }
        std::fs::write(set.fixture(), file).expect("fixture written");
    }
    let file =
        std::fs::read_to_string(set.fixture()).expect("a fixture: record it with PSCALE_RECORD=1");
    let recorded: BTreeMap<usize, String> = file
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| {
            let (i, a) = l.split_once('\t')?;
            Some((i.parse().ok()?, unesc(a)))
        })
        .collect();
    let answers: Vec<String> = recorded.into_values().collect();
    assert_eq!(
        answers.len(),
        RECORDED as usize * QUERIES_PER_TABLE,
        "re-record"
    );
    let (cases, explained, diffs) = compare(set, 0..RECORDED, &answers);
    assert!(
        diffs.is_empty(),
        "{} of {cases} differ ({explained} explained):\n{}",
        diffs.len(),
        diffs.join("\n")
    );
    assert_eq!(explained, 0, "each of these results fits 38 digits");
}

#[test]
#[ignore = "needs Postgres 17: PSCALE_PG17"]
#[expect(
    clippy::print_stderr,
    reason = "a manual oracle run reports what differed and its counts"
)]
fn aggregates_match_live_postgres() {
    let conn = pg::conninfo().expect("PSCALE_PG17 names a Postgres 17");
    let n: u64 = std::env::var("PSCALE_FUZZ_SEEDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(100);
    let seeds = RECORDED..RECORDED + n;
    for set in [Set::Any, Set::Ordered, Set::Within] {
        let answers = theirs(set, &conn, seeds.clone());
        let (cases, explained, diffs) = compare(set, seeds.clone(), &answers);
        for d in diffs.iter().take(20) {
            eprintln!("{d}");
        }
        eprintln!(
            "{cases} queries, {explained} explained, {} differ",
            diffs.len()
        );
        assert!(diffs.is_empty());
    }
}
