//! Random window functions (AC-354): those of `oracle/windows.sql`, which this file writes, give
//! the rows recorded from Postgres 17 on the executor and on the reference evaluator; over more
//! rows than a batch the two give the same.
//!
//! `PSCALE_RECORD=1 cargo test -p pscale-sql --test windows -- --ignored` writes the statements,
//! `scripts/pg-oracle.py record crates/sql/tests/oracle/windows.sql` their answers.

#[path = "support/corpus.rs"]
#[allow(dead_code, reason = "only the recorded statements are read")]
mod corpus;
#[path = "support/refeval.rs"]
mod refeval;
#[path = "support/resultkit.rs"]
#[allow(dead_code, reason = "the statements are random, not the result corpus")]
mod resultkit;

use std::fmt::Write as _;

use pscale_exec::memory::MemoryBudget;
use pscale_exec::plan::PhysicalPlan;
use pscale_exec::scalar::eval::Env;
use pscale_exec::testgen::Rng;
use pscale_exec::testgen::source::MemSource;
use pscale_exec::types::Datum;
use pscale_sql::plan::PlanSettings;
use pscale_sql::{MemCatalog, Settings, bind_sql};
use refeval::Tables;

const STATEMENTS: u64 = 500;
const TABLE: &str = "create table w (id int4 primary key, p int4, i int4, j int8, n numeric, \
                     f float8, s text, t timestamp, b bool);";

/// A value of each column of `w`: few enough that many are equal, and some null.
fn row(rng: &mut Rng, id: u64, parts: u64) -> String {
    let mut one = |of: &[&str]| match rng.chance(6) {
        true => "null".to_owned(),
        false => rng.pick(of).to_owned(),
    };
    let ints = ["1", "2", "3", "5", "8", "-4", "0", "13"];
    let i = one(&ints);
    let j = one(&["10", "20", "21", "35", "-7", "9223372036854775807", "0"]);
    let n = one(&["1.5", "2.25", "0", "-3", "7.125", "100", "2.5"]);
    let f = one(&[
        "1.5",
        "-2.25",
        "0",
        "'nan'",
        "'infinity'",
        "'-infinity'",
        "4",
    ]);
    let s = one(&["'a'", "'b'", "''", "'a longer text than fits'", "'c'"]);
    let t = one(&[
        "'2024-01-31'",
        "'2024-02-29 12:00'",
        "'2024-03-01'",
        "'1999-12-31 23:59:59'",
        "'2024-03-31'",
    ]);
    let b = one(&["true", "false"]);
    let p = match rng.chance(8) {
        true => "null".to_owned(),
        false => rng.below(parts).to_string(),
    };
    format!("({id}, {p}, {i}, {j}, {n}, {f}, {s}, {t}, {b})")
}

fn rows(rng: &mut Rng, n: u64, parts: u64) -> String {
    let rows: Vec<String> = (1..=n).map(|id| row(rng, id, parts)).collect();
    format!("insert into w values\n  {}", rows.join(",\n  "))
}

/// One end of a frame, whose place is 0 to 4 from the partition's first row to its last.
fn end(rng: &mut Rng, place: u64, distances: &[&str]) -> String {
    match place {
        0 => "unbounded preceding".into(),
        1 => format!("{} preceding", rng.pick(distances)),
        2 => "current row".into(),
        3 => format!("{} following", rng.pick(distances)),
        _ => "unbounded following".into(),
    }
}

/// A frame counted in `mode`, or none.
fn frame(rng: &mut Rng, mode: &str, distances: &[&str]) -> String {
    if rng.chance(5) {
        return String::new();
    }
    let place = |rng: &mut Rng, from: u64, to: u64| loop {
        let p = from + rng.below(to - from + 1);
        if !distances.is_empty() || p.is_multiple_of(2) {
            return p;
        }
    };
    let from = place(rng, 0, 3);
    let start = end(rng, from, distances);
    let frame = if from < 3 && rng.chance(6) {
        format!(" {mode} {start}")
    } else {
        // Not an end before the start, which is a syntax error; the same distance may be.
        let to = place(rng, from.max(1), 4);
        format!(" {mode} between {start} and {}", end(rng, to, distances))
    };
    let exclude = [
        "",
        "",
        "",
        " exclude current row",
        " exclude group",
        " exclude ties",
    ];
    frame + rng.pick(&exclude)
}

/// A window, and whether the order in it tells all rows of a partition apart.
fn window(rng: &mut Rng) -> (String, bool) {
    let mut w = match rng.below(4) {
        0 => String::new(),
        1 => "partition by p".into(),
        2 => "partition by p, b".into(),
        _ => "partition by i % 3".into(),
    };
    let way = |rng: &mut Rng| rng.pick(&["", "", " desc", " nulls first", " desc nulls last"]);
    // A distance needs one key.
    if rng.chance(4) {
        let (key, distances): (&str, &[&str]) = rng.pick(&[
            ("i", &["1", "3", "0", "2147483647"][..]),
            ("j", &["1", "10", "0", "9223372036854775807"][..]),
            ("n", &["1", "0.75", "0", "'infinity'"][..]),
            ("f", &["1.5", "0", "3", "'infinity'"][..]),
            ("t", &["'1 mon'", "'1 day'", "'0'", "'30 days 12:00'"][..]),
        ]);
        let way = way(rng);
        let frame = frame(rng, "range", distances);
        return (format!("{w} order by {key}{way}{frame}"), false);
    }
    let keys = match rng.below(5) {
        0 => vec![],
        1 => vec!["i"],
        2 => vec!["s", "i"],
        3 => vec!["b"],
        _ => vec!["f", "t"],
    };
    let total = !rng.chance(3);
    let keys = keys.into_iter().chain(total.then_some("id"));
    let keys: Vec<String> = keys.map(|k| format!("{k}{}", way(rng))).collect();
    if !keys.is_empty() {
        let _ = write!(w, " order by {}", keys.join(", "));
    }
    let counts = &["0", "1", "2", "4", "100"][..];
    // Which rows a frame of rows holds is known only where the order is total.
    let mode = match rng.below(3) {
        0 if total => ("rows", counts),
        1 if !keys.is_empty() => ("groups", counts),
        _ => ("range", &[][..]),
    };
    let frame = frame(rng, mode.0, mode.1);
    (w + &frame, total)
}

/// A call whose answer does not depend on how peers are ordered, unless they are `total`ly.
fn call(rng: &mut Rng, total: bool) -> String {
    let any = [
        "rank()",
        "dense_rank()",
        "percent_rank()",
        "cume_dist()",
        "count(*)",
        "count(s)",
        "sum(i)",
        "sum(j)",
        "sum(n)",
        "avg(i)",
        "avg(n)",
        "min(i)",
        "max(n)",
        "min(f)",
        "max(s)",
        "min(s)",
        "max(t)",
        "bool_and(b)",
        "bool_or(b)",
        "sum(i) filter (where b)",
        "count(*) filter (where i > 2)",
        "max(f) filter (where not b)",
        "bit_or(i)",
        "bit_or(i::bit(6))",
        "bit_and(j::bit(9))",
        "bit_xor(i::bit(6))",
        "var_pop(i)",
        "stddev(n)",
        "var_samp(j)",
        "sum(t - '2024-01-01')",
        "avg(t - '2024-01-01')",
        "sum(i::money)",
    ];
    let ordered = [
        "row_number()",
        "ntile(3)",
        "ntile(p + 1)",
        "lag(i)",
        "lead(s, 2)",
        "lag(n, p, -1)",
        "lead(t, i, t)",
        "first_value(s)",
        "last_value(i)",
        "first_value(n)",
        "last_value(t)",
        "nth_value(id, 2)",
        "nth_value(s, id % 4 + 1)",
        "array_agg(id)",
        "string_agg(s, '-')",
        "array_agg(i) filter (where b)",
        "sum(id * i)",
    ];
    match total && rng.chance(2) {
        true => rng.pick(&ordered).to_owned(),
        false => rng.pick(&any).to_owned(),
    }
}

/// A query of two windows.
fn statement(rng: &mut Rng) -> String {
    let mut calls = Vec::new();
    for _ in 0..2 {
        let (w, total) = window(rng);
        for _ in 0..2 {
            let (call, name) = (call(rng, total), calls.len());
            calls.push(format!("{call} over ({}) c{name}", w.trim_start()));
        }
    }
    let filter = rng.pick(&["", "", "", " where i > 0", " where p = 1"]);
    format!("select id, {} from w{filter} order by id", calls.join(", "))
}

fn corpus_text() -> String {
    let mut rng = Rng::new(3_142);
    let mut text = format!("{TABLE}\n{};\n", rows(&mut rng, 16, 3));
    for _ in 0..STATEMENTS {
        let _ = write!(text, "--# rows ordered\n{}\n", statement(&mut rng));
    }
    text
}

/// What the executor and the reference evaluator give for `sql`.
fn answers(
    catalog: &MemCatalog,
    tables: &mut Tables,
    sql: &str,
) -> (Vec<Vec<Datum>>, Vec<Vec<Datum>>) {
    let ours = executed(catalog, tables, sql);
    let modelled = resultkit::execute(catalog, tables, sql, &PlanSettings::default());
    (ours, modelled.unwrap_or_else(|e| panic!("{sql}: {e:?}")).1)
}

fn executed(catalog: &MemCatalog, tables: &Tables, sql: &str) -> Vec<Vec<Datum>> {
    let bound = bind_sql(catalog, &Settings::default(), sql, &[]);
    let bound = bound.unwrap_or_else(|e| panic!("{sql}: {e:?}"));
    let q = pscale_sql::plan::plan_with(&bound, &PlanSettings::default());
    let q = q.unwrap_or_else(|e| panic!("{sql}: {e:?}"));
    let mut source = MemSource::new();
    scans(&q.root, tables, &mut source);
    let budget = MemoryBudget::new(1 << 28);
    let ours = pscale_exec::ops::run_query(&q, &budget, Env::default(), &source);
    ours.unwrap_or_else(|e| panic!("{sql}: {e:?}"))
}

fn scans(p: &PhysicalPlan, tables: &Tables, into: &mut MemSource) {
    if let PhysicalPlan::SeqScan { table, .. } | PhysicalPlan::IndexScan { table, .. } = p {
        into.insert(table, &tables[&table.id]).expect("rows encode");
    }
    p.children().iter().for_each(|c| scans(c, tables, into));
}

#[test]
fn random_windows_give_postgres_rows() {
    let path = corpus::oracle_dir().join("windows.sql");
    let text = std::fs::read_to_string(path).expect("the statements");
    assert_eq!(
        text,
        corpus_text(),
        "windows.sql is not what this file writes"
    );
    let c = corpus::load("windows");
    let setup = &corpus::sections(&text)[0].body;
    let mut tables = resultkit::load(&c.catalog, setup);
    for case in &c.cases {
        let sql = case["sql"].as_str().expect("a statement");
        let theirs = resultkit::recorded(&case["rows"]);
        let (ours, modelled) = answers(&c.catalog, &mut tables, sql);
        assert_eq!(resultkit::text(&ours), theirs, "the executor: {sql}");
        assert_eq!(resultkit::text(&modelled), theirs, "the reference: {sql}");
        // Each alone: what sorts for it may have been of a call that nobody reads.
        for k in 1..theirs[0].len() {
            let sql = format!("select id, c{} from ({sql}) s order by id", k - 1);
            let ours = resultkit::text(&executed(&c.catalog, &tables, &sql));
            let alone = theirs.iter().map(|r| vec![r[0].clone(), r[k].clone()]);
            assert_eq!(ours, alone.collect::<Vec<_>>(), "{sql}");
        }
    }
}

#[test]
fn windows_over_many_batches() {
    let mut rng = Rng::new(77);
    let mut catalog = MemCatalog::new();
    catalog.apply_ddl(TABLE).expect("a table");
    let mut tables = resultkit::load(&catalog, &rows(&mut rng, 5_000, 60));
    let more = std::env::var("PSCALE_FUZZ_SEEDS");
    for _ in 0..more.map_or(40, |n| n.parse().expect("a number")) {
        let sql = statement(&mut rng);
        // The reference tries each row of a partition for each other.
        if sql.contains("% 3") || sql.matches("over (partition by p").count() < 4 {
            continue;
        }
        let (ours, modelled) = answers(&catalog, &mut tables, &sql);
        for (a, b) in ours.iter().zip(&modelled) {
            // `NaN` is not equal to itself.
            assert!(
                a == b || format!("{a:?}") == format!("{b:?}"),
                "{sql}: {a:?} {b:?}"
            );
        }
        assert_eq!(ours.len(), modelled.len(), "{sql}");
    }
}

/// Of `vector`, which the Postgres that recorded the others does not have: a frame's sum and average
/// are those of its rows grouped.
#[test]
fn vectors_over_frames_add_up_as_their_rows_do() {
    let catalog = MemCatalog::new();
    let run = |sql: &str| resultkit::text(&executed(&catalog, &Tables::new(), sql));
    let from = "from (values (1, 1, '[1,2.5]'::vector), (2, 1, '[0.1,-4]'), (3, 1, null), \
                (4, 1, '[1e10,7]'), (5, 2, '[3,3]'), (6, 2, '[-1,0.25]')) t(i, p, v)";
    for (frame, rows) in [
        ("partition by p order by i", "p = $p and i <= $i"),
        ("order by i rows 1 preceding", "i between $i - 1 and $i"),
        (
            "order by i rows between 2 preceding and 1 following exclude current row",
            "i between $i - 2 and $i + 1 and i <> $i",
        ),
    ] {
        let framed = run(&format!(
            "select sum(v) over ({frame}), avg(v) over ({frame}) {from} order by i"
        ));
        assert_eq!(framed.len(), 6);
        for (i, framed) in (1..).zip(&framed) {
            let p = if i < 5 { "1" } else { "2" };
            let rows = rows.replace("$p", p).replace("$i", &i.to_string());
            let grouped = run(&format!("select sum(v), avg(v) {from} where {rows}"));
            assert_eq!(framed, &grouped[0], "row {i} of ({frame})");
        }
    }
}

/// Writes `oracle/windows.sql`.
#[test]
#[ignore = "writes the statements"]
fn write_the_statements() {
    if std::env::var_os("PSCALE_RECORD").is_some() {
        let path = corpus::oracle_dir().join("windows.sql");
        std::fs::write(path, corpus_text()).expect("written");
    }
}
