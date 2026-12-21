//! The plan oracle (AC-64, AC-65): hand-built plans covering each
//! operator and aggregate the executor runs, over two seeded tables with
//! nulls, duplicates, negative zero, NaN and infinities. Each plan is
//! rendered as one query (`testgen::plan_sql`); Postgres 17's result
//! types, and its rows in text format (in order where the plan sorts,
//! else sorted) or its SQLSTATE, are recorded in `fixtures/plans.tsv` by
//! `scripts/pg-oracle.sh`, and the executor must equal them exactly.

#[path = "../common/mod.rs"]
mod common;
mod corpus;
mod grouped;
mod queries;

use std::collections::BTreeMap;

use common::{pg, plans};
use corpus::Query;
use pscale_exec::testgen::source::MemSource;
use pscale_exec::testgen::{plan_sql, sql};

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/plans.tsv");

fn esc(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\n', "\\n")
}

fn unesc(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        match (c, c == '\\') {
            (_, true) => match it.next() {
                Some('n') => out.push('\n'),
                Some(o) => out.push(o),
                None => {}
            },
            (c, false) => out.push(c),
        }
    }
    out
}

fn record(path: &str, qs: &[Query], answers: &BTreeMap<String, String>) {
    let mut file = String::from(
        "# Recorded from Postgres 17 by scripts/pg-oracle.sh (crates/exec/tests/plan_oracle):\n\
         # query<TAB>digest of its SQL<TAB>result types<TAB>rows joined by U+001E (sorted unless the plan orders them), or ERROR <sqlstate>.\n",
    );
    let digests: BTreeMap<&str, String> = qs
        .iter()
        .map(|q| (q.name, plans::digest(&q.plan)))
        .collect();
    for (name, a) in answers {
        file.push_str(&format!("{name}\t{}\t{}\n", digests[name.as_str()], esc(a)));
    }
    std::fs::write(path, file).expect("fixture written");
}

#[test]
fn plans_match_recorded_postgres() {
    let mut qs = queries::queries();
    qs.extend(grouped::queries());
    assert!(qs.len() >= 80, "AC-64 asks for at least 80 queries");
    let mut names: Vec<&str> = qs.iter().map(|q| q.name).collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), qs.len(), "query names are unique");
    if std::env::var("PSCALE_RECORD").is_ok_and(|v| v == "1") {
        let conn = pg::conninfo().expect("PSCALE_PG17 names a Postgres 17");
        let path = std::env::var("PSCALE_RECORD_TO").unwrap_or_else(|_| FIXTURE.into());
        let (t, trows) = corpus::t();
        let (u, urows) = corpus::u();
        let setup = sql::table("t", &t.columns, &trows) + &sql::table("u", &u.columns, &urows);
        let named: Vec<(String, &pscale_exec::plan::PhysicalPlan, bool)> = qs
            .iter()
            .map(|q| (q.name.to_string(), &q.plan, q.ordered))
            .collect();
        record(&path, &qs, &plans::theirs(&conn, &setup, &named));
        if path != FIXTURE {
            return;
        }
    }
    let file = std::fs::read_to_string(FIXTURE)
        .expect("fixtures/plans.tsv: record it with scripts/pg-oracle.sh");
    let recorded: BTreeMap<&str, (&str, String)> = file
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| {
            let (n, rest) = l.split_once('\t')?;
            let (d, a) = rest.split_once('\t')?;
            Some((n, (d, unesc(a))))
        })
        .collect();
    assert_eq!(recorded.len(), qs.len(), "re-record: the corpus changed");
    let (t, trows) = corpus::t();
    let (u, urows) = corpus::u();
    let mut src = MemSource::new();
    src.insert(&t, &trows).expect("t encodes");
    src.insert(&u, &urows).expect("u encodes");
    let mut diffs = Vec::new();
    for q in &qs {
        let (sql, want) = recorded
            .get(q.name)
            .unwrap_or_else(|| panic!("{} not recorded", q.name));
        assert_eq!(
            *sql,
            plans::digest(&q.plan),
            "{}: its SQL changed: re-record",
            q.name
        );
        let (got, _) = plans::ours(&q.plan, q.ordered, &src);
        if &got != want {
            diffs.push(format!(
                "{}: {}\n  postgres: {want}\n  pscale:   {got}",
                q.name,
                plan_sql::plan(&q.plan).unwrap_or_default()
            ));
        }
    }
    assert!(
        diffs.is_empty(),
        "{} of {} differ:\n{}",
        diffs.len(),
        qs.len(),
        diffs.join("\n")
    );
}
