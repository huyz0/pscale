//! The plan cache against fresh plans (AC-46): every result-corpus statement run through the
//! cache returns Postgres 17's answer, and each of its literal mutations, served by the
//! normalised entry, returns the same rows or the same SQLSTATE as planning the mutated text
//! afresh. The tables after DML are compared too.

#[path = "support/corpus.rs"]
#[allow(
    dead_code,
    reason = "these tests read the corpus, not the difference registry"
)]
mod corpus;
#[path = "support/refeval.rs"]
mod refeval;
#[path = "support/resultkit.rs"]
#[allow(dead_code, reason = "the result oracle uses the rest")]
mod resultkit;

use std::io::Write as _;

use pscale_exec::scalar::eval::Env;
use pscale_sql::cache::{CacheKey, PlanCache};
use pscale_sql::plan::PlanSettings;
use pscale_sql::{Catalog, Settings};
use refeval::{Failure, Tables};
use resultkit::{TextRow, execute, sorted, text};

fn env() -> Env<'static> {
    Env {
        params: &[],
        init: pscale_exec::scalar::eval::Init::Values(&[]),
        style: Default::default(),
        now: Some(refeval::NOW),
        session: None,
        budget: None,
        patterns: None,
    }
}

fn key(catalog: &dyn Catalog) -> CacheKey {
    CacheKey {
        database: 1,
        catalog_version: catalog.version(),
        search_path: vec!["public".into()],
        role: 10,
        row_security: true,
        standard_conforming_strings: true,
        plan: PlanSettings::default(),
    }
}

/// Rows, then each table's rows, as text (`NaN` compares equal to itself there).
type Outcome = Result<(Vec<TextRow>, Vec<Vec<TextRow>>), String>;

fn as_text(tables: &Tables) -> Vec<Vec<TextRow>> {
    tables.values().map(|rows| text(rows)).collect()
}

fn cached(cache: &mut PlanCache, catalog: &dyn Catalog, tables: &Tables, sql: &str) -> Outcome {
    let mut tables = tables.clone();
    let hit = cache
        .plan(catalog, &Settings::default(), &key(catalog), sql, &env())
        .map_err(|e| e.code.as_str().to_string())?;
    hit.plan
        .generic
        .query
        .schema()
        .map_err(|e| format!("invalid plan: {e:?}"))?;
    let rows = refeval::run(&hit.plan.generic.query, &mut tables, &hit.params)
        .map_err(|e: Failure| e.code)?;
    Ok((sorted(text(&rows)), as_text(&tables)))
}

fn fresh(catalog: &pscale_sql::MemCatalog, tables: &Tables, sql: &str) -> Outcome {
    let mut tables = tables.clone();
    let (_, rows) =
        execute(catalog, &mut tables, sql, &PlanSettings::default()).map_err(|e| e.code)?;
    Ok((sorted(text(&rows)), as_text(&tables)))
}

/// `sql` with its literals changed, every one or only the `only`-th: integers by `step` (zero
/// becomes one), strings by their last character, fractions to another fraction.
fn mutate(sql: &str, step: i64, only: Option<usize>) -> String {
    let s = sql.as_bytes();
    let mut seen = 0usize;
    let mut this = || {
        seen += 1;
        only.is_none_or(|k| k + 1 == seen)
    };
    let mut out = String::with_capacity(sql.len());
    let mut i = 0;
    let ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    while i < s.len() {
        let b = s[i];
        let prev = i > 0 && ident(s[i - 1]);
        if b == b'\'' && !prev {
            let mut j = i + 1;
            while j < s.len() && !(s[j] == b'\'' && s.get(j + 1) != Some(&b'\'')) {
                j += if s[j] == b'\'' { 2 } else { 1 };
            }
            let inner = &sql[i + 1..j.min(s.len())];
            let changed = match inner.chars().last() {
                _ if !this() => inner.to_string(),
                Some(c) if c.is_ascii_digit() => {
                    let d = (c as u8 - b'0' + 1) % 10;
                    format!("{}{d}", &inner[..inner.len() - 1])
                }
                Some(_) | None => format!("{inner}{}", if step > 0 { "x" } else { "" }),
            };
            out.push('\'');
            out.push_str(&changed);
            out.push('\'');
            i = j + 1;
        } else if b.is_ascii_digit() && !prev {
            let mut j = i;
            while j < s.len() && (s[j].is_ascii_digit() || s[j] == b'.') {
                j += 1;
            }
            let lit = &sql[i..j];
            if !this() {
                out.push_str(lit);
            } else if lit.contains('.') {
                out.push_str(if step > 0 { "2.5" } else { "0.25" });
            } else if let Ok(v) = lit.parse::<i64>() {
                let n = if v == 0 { 1 } else { v.saturating_add(step) };
                out.push_str(&n.to_string());
            } else {
                out.push_str(lit);
            }
            i = j;
        } else {
            out.push(b as char);
            i += 1;
        }
    }
    out
}

/// A plan kept from one transaction tells the time of the next.
#[test]
fn a_cached_plan_reads_the_clock_when_it_runs() {
    let (c, _) = resultkit::base();
    let mut cache = PlanCache::new(1 << 20);
    let budget = pscale_exec::memory::MemoryBudget::new(1 << 20);
    let mut run = |now| {
        let env = Env {
            now: Some(now),
            ..env()
        };
        let sql = "select current_date, extract(minute from now()), age(date '2026-12-24')";
        let hit = cache
            .plan(
                &c.catalog,
                &Settings::default(),
                &key(&c.catalog),
                sql,
                &env,
            )
            .expect("plans");
        let env = Env {
            params: &hit.params,
            ..env
        };
        let src = pscale_exec::testgen::source::MemSource::new();
        let rows =
            pscale_exec::ops::run_query(&hit.plan.generic.query, &budget, env, &src).expect("runs");
        text(&rows)
    };
    let row = |r: [&str; 3]| vec![r.map(|v| Some(v.to_string())).to_vec()];
    assert_eq!(run(refeval::NOW), row(["2026-12-22", "0", "-2 days"]));
    let later = refeval::NOW + (24 * 60 + 5) * 60_000_000;
    assert_eq!(run(later), row(["2026-12-23", "5", "-1 days"]));
}

#[test]
fn mutated_literals_answer_as_fresh_plans() {
    let (c, base) = resultkit::base();
    let mut cache = PlanCache::new(64 << 20);
    let (mut checked, mut mutated, mut failures) = (0usize, 0usize, Vec::new());
    for case in &c.cases {
        let sql = case["sql"].as_str().unwrap_or_default();
        let theirs = fresh(&c.catalog, &base, sql);
        if matches!(&theirs, Err(code) if code == "0A000") {
            continue;
        }
        checked += 1;
        let as_written = theirs.as_ref().err().cloned();
        let ours = cached(&mut cache, &c.catalog, &base, sql);
        if ours != theirs {
            failures.push(format!(
                "{sql}\n    cached {:?}\n    fresh {:?}",
                ours.map(|o| o.0),
                theirs.map(|o| o.0)
            ));
        }
        // Every literal together, then each alone: a plan can rest on two literals agreeing.
        let alone = (0..4).map(|k| (1, Some(k)));
        for (step, only) in [(1, None), (-1, None)].into_iter().chain(alone) {
            let m = mutate(sql, step, only);
            if m == sql {
                continue;
            }
            mutated += 1;
            let theirs = fresh(&c.catalog, &base, &m);
            let ours = cached(&mut cache, &c.catalog, &base, &m);
            // Of two literals that do not convert, the cache tells the first in the text, as
            // Postgres does; a fresh plan folds the one whose type needs no setting first.
            let conversion = |code: &String| CONVERSION.contains(&code.as_str());
            let either = || {
                let mut alone = (0..32).filter_map(|k| {
                    let m = mutate(sql, step, Some(k));
                    let e = fresh(&c.catalog, &base, &m).err().filter(conversion);
                    e.filter(|e| Some(e) != as_written.as_ref())
                });
                let (first, second) = (alone.next(), alone.next());
                let told = ours.as_ref().err() == first.as_ref();
                let other = theirs.as_ref().err().is_some_and(conversion);
                only.is_none() && other && told && second.is_some()
            };
            // Nor does a fresh plan convert what no row would read; Postgres does.
            let unread = m.ends_with("where false")
                && ours.as_ref().err().is_some_and(conversion)
                && theirs.is_ok();
            if ours != theirs && !unread && !either() {
                failures.push(format!(
                    "{m}\n    cached {:?}\n    fresh {:?}",
                    ours.map(|o| o.0),
                    theirs.map(|o| o.0)
                ));
            }
        }
    }
    let (hits, misses) = cache.stats();
    let summary = format!(
        "plan cache: {checked} statements, {mutated} mutations, {hits} hits, {misses} misses, {} failed",
        failures.len()
    );
    let _ = writeln!(std::io::stderr(), "{summary}");
    assert!(failures.is_empty(), "{summary}:\n{}", failures.join("\n"));
    assert!(
        hits as usize * 3 >= mutated,
        "{summary}: too few normalised hits"
    );
}

/// Literal-conversion SQLSTATEs: invalid text representation, out of range, invalid datetime
/// format, datetime field out of range, invalid time zone displacement.
const CONVERSION: [&str; 6] = ["22P02", "22003", "22007", "22008", "22009", "22015"];

/// The error corpus (tables empty, as the corpus leaves them) through the cache: each statement
/// and its literal mutations run, or fail with the SQLSTATE, as a fresh plan of the same text.
/// A literal's conversion error comes from execution start on both paths.
#[test]
fn error_corpus_mutations_fail_as_fresh_plans() {
    let c = corpus::load("errors");
    let mut cache = PlanCache::new(64 << 20);
    let fresh = |sql: &str| -> Result<(), String> {
        let code = |e: pscale_sql::SqlError| e.code.as_str().to_string();
        let bound = pscale_sql::bind_simple(&c.catalog, &Settings::default(), sql).map_err(code)?;
        let q = pscale_sql::plan::plan_with(&bound, &PlanSettings::default()).map_err(code)?;
        refeval::run(&q, &mut Tables::new(), &[])
            .map(drop)
            .map_err(|e| e.code)
    };
    let (mut checked, mut converted_early, mut failures) = (0usize, 0usize, Vec::new());
    for case in &c.cases {
        let sql = case["sql"].as_str().unwrap_or_default();
        let alone = (0..4).map(|k| (1, Some(k)));
        let texts = [(0, None), (1, None), (-1, None)].into_iter().chain(alone);
        for (step, only) in texts {
            let m = if step == 0 {
                sql.to_string()
            } else {
                mutate(sql, step, only)
            };
            if step != 0 && m == sql {
                continue;
            }
            checked += 1;
            let ours = cache
                .plan(
                    &c.catalog,
                    &Settings::default(),
                    &key(&c.catalog),
                    &m,
                    &env(),
                )
                .map_err(|e| e.code.as_str().to_string())
                .and_then(|hit| {
                    refeval::run(&hit.plan.generic.query, &mut Tables::new(), &hit.params)
                        .map(drop)
                        .map_err(|e| e.code)
                });
            let theirs = fresh(&m);
            // A cached plan converts its literals at execution start, before any row, as
            // Postgres converts them at parse analysis; a fresh plan folds them into the scan,
            // so over an empty table it never converts them.
            let early = matches!((&ours, &theirs), (Err(code), Ok(())) if CONVERSION.contains(&code.as_str()));
            converted_early += usize::from(early);
            if ours != theirs && !early {
                failures.push(format!("{m}\n    cached {ours:?}\n    fresh {theirs:?}"));
            }
        }
    }
    let (hits, _) = cache.stats();
    let summary = format!(
        "error corpus: {checked} texts, {hits} hits, {converted_early} converted early, {} failed",
        failures.len()
    );
    let _ = writeln!(std::io::stderr(), "{summary}");
    assert!(failures.is_empty(), "{summary}:\n{}", failures.join("\n"));
    assert!(hits > 0, "{summary}: no text was served from the cache");
}
