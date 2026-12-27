//! The oracle tests: describe, error and operator answers against fixtures recorded from
//! Postgres 17 by `scripts/pg-oracle.py record` (AC-30, AC-32 to AC-35).
//!
//! A fixture holds the hash of the corpus it was recorded from, so an edited corpus with an old
//! fixture fails here until it is re-recorded. Errors Postgres raises while converting a
//! literal at parse analysis are raised here at execution start (OQ-52): for the codes in
//! [`DEFERRED`] the binder must accept the statement, and the result oracle checks the error
//! itself. Every other code, class 22 included, must match here.

use std::collections::BTreeMap;
use std::io::Write as _;

/// The literal-conversion errors Postgres raises at parse analysis and pscale at execution
/// start: invalid text representation, out of range, invalid datetime format, datetime field
/// out of range, invalid time zone displacement.
const DEFERRED: [&str; 6] = ["22P02", "22003", "22007", "22008", "22009", "22015"];

/// Whether Postgres's error is one pscale raises at execution start: a [`DEFERRED`] code, or
/// a `22023` that input conversion raises: bytea's invalid hexadecimal input, or a timestamptz
/// literal's unknown time zone.
fn deferred(code: &str, message: &str) -> bool {
    DEFERRED.contains(&code)
        || (code == "22023"
            && (message.starts_with("invalid hexadecimal")
                || (message.starts_with("time zone \"") && message.ends_with("\" not recognized"))))
}

use pscale_sql::ir::{Expr, Rel};
use pscale_sql::{Bound, Place, Settings, SqlError, Statement, bind_sql};
use serde_json::Value;

#[path = "support/corpus.rs"]
mod corpus;
use corpus::{Corpus, differences, load, masks, oracle_dir, sections};

/// What the tests saw, gathered across corpora so one run lists every mismatch.
#[derive(Default)]
struct Report {
    checked: usize,
    deferred: usize,
    planned: usize,
    refused: BTreeMap<String, usize>,
    failures: Vec<String>,
}

impl Report {
    fn fail(&mut self, corpus: &str, sql: &str, what: String) {
        self.failures.push(format!("{corpus}: {sql}\n    {what}"));
    }

    /// Fails on any mismatch; `refusals` is every feature the registry lists.
    fn finish(self, label: &str, mut refusals: Option<BTreeMap<String, usize>>) {
        let mut failures = self.failures;
        if let Some(rows) = refusals.as_mut() {
            for (feature, n) in &self.refused {
                match rows.get_mut(feature) {
                    Some(c) => *c += n,
                    None => failures.push(format!(
                        "0A000 \"{feature}\" has no row in differences.toml"
                    )),
                }
            }
        }
        // Shown with --nocapture, and in the failure.
        let summary = format!(
            "{label}: {} checked, {} planned and validated, {} literal conversions deferred to execution, {} refused (0A000), {} failed",
            self.checked,
            self.planned,
            self.deferred,
            self.refused.values().sum::<usize>(),
            failures.len()
        );
        let _ = writeln!(std::io::stderr(), "{summary}");
        assert!(failures.is_empty(), "{summary}:\n{}", failures.join("\n"));
    }
}

fn bind(c: &Corpus, sql: &str) -> Result<Bound, SqlError> {
    bind_sql(&c.catalog, &Settings::default(), sql, &[])
}

/// The recorder runs an `oper` case as `create temp view pg_oracle_v as <sql>`, so Postgres's
/// positions there count this prefix.
const OPER_PREFIX: u64 = "create temp view pg_oracle_v as ".len() as u64;

fn expected_error(case: &Value) -> Option<(&str, &str, Option<u64>)> {
    let e = case.get("error")?;
    let shift = if case["mode"] == "oper" {
        OPER_PREFIX
    } else {
        0
    };
    Some((
        e["code"].as_str()?,
        e["message"].as_str()?,
        e["position"].as_u64().map(|p| p - shift),
    ))
}

/// Compares one error; a refusal counts towards its registry row.
///
/// A refusal stands in for Postgres's answer only where Postgres accepts the statement (or
/// fails converting a literal, which happens at execution here): where Postgres rejects it,
/// the binder must reject it the same way before it refuses.
fn check_error(r: &mut Report, c: &Corpus, case: &Value, got: &SqlError) {
    let sql = case["sql"].as_str().unwrap_or_default();
    let want = expected_error(case);
    let feature = got
        .message
        .strip_suffix(" is not supported")
        .unwrap_or(&got.message);
    let masked = want.is_some_and(|(code, message, _)| {
        masks().get(feature).is_some_and(|m| {
            m.iter().any(|mask| match mask.split_once(':') {
                Some((c, prefix)) => c == code && message.starts_with(prefix),
                None => mask == code,
            })
        })
    });
    let pg_rejects = want.is_some_and(|(code, m, _)| !deferred(code, m));
    if got.code.as_str() == "0A000" && (!pg_rejects || masked) {
        *r.refused.entry(feature.to_string()).or_default() += 1;
        return;
    }
    match want {
        Some((code, message, position)) => {
            if got.code.as_str() != code || got.message != message {
                r.fail(
                    c.name,
                    sql,
                    format!(
                        "error {} \"{}\", Postgres {code} \"{message}\"",
                        got.code, got.message
                    ),
                );
            } else if let Some((what, pg, ours)) = [
                ("detail", &case["error"]["detail"], &got.detail),
                ("hint", &case["error"]["hint"], &got.hint),
            ]
            .into_iter()
            .find(|(_, pg, ours)| pg.as_str() != ours.as_deref())
            {
                r.fail(
                    c.name,
                    sql,
                    format!("{what} {ours:?}, Postgres {:?}", pg.as_str()),
                );
            } else if position.map(|p| p as u32) != got.position {
                r.fail(
                    c.name,
                    sql,
                    format!("error at {:?}, Postgres at {position:?}", got.position),
                );
            }
        }
        None => r.fail(
            c.name,
            sql,
            format!(
                "error {} \"{}\", Postgres accepts it",
                got.code, got.message
            ),
        ),
    }
}

fn check_describe(r: &mut Report, c: &Corpus, case: &Value) {
    let sql = case["sql"].as_str().unwrap_or_default();
    let parse_only = case["args"].as_str() == Some("parse");
    let want = expected_error(case);
    r.checked += 1;
    if parse_only {
        let got = pscale_sql::parse::parse(sql, true);
        match (got, want) {
            (Ok(_), Some(("42601", m, _))) => r.fail(c.name, sql, format!("parses, Postgres: {m}")),
            (Err(e), _) => check_error(r, c, case, &e),
            (Ok(_), _) => {}
        }
        return;
    }
    match (bind(c, sql), want) {
        (Ok(_), Some((code, m, _))) if deferred(code, m) => r.deferred += 1,
        (Ok(b), Some((code, m, _))) => r.fail(
            c.name,
            sql,
            format!("binds as {:?}, Postgres {code} \"{m}\"", describe(&b)),
        ),
        (Err(e), _) => check_error(r, c, case, &e),
        (Ok(b), None) => {
            let got = describe(&b);
            let d = &case["describe"];
            let want = (
                d["columns"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|col| {
                        (
                            col[0].as_str().unwrap_or_default().to_string(),
                            corpus::built_in(col[1].as_u64().unwrap_or_default() as u32),
                            col[2].as_i64().unwrap_or_default() as i32,
                        )
                    })
                    .collect::<Vec<_>>(),
                d["params"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|p| p.as_u64().unwrap_or_default() as u32)
                    .collect(),
            );
            if got != want {
                r.fail(
                    c.name,
                    sql,
                    format!("describes as {got:?}, Postgres {want:?}"),
                );
            }
            check_plan(r, c, sql, &b, &got.0);
        }
    }
}

/// AC-44: a statement that plans yields a plan whose every expression type-checks against its
/// input and whose output types are the described ones. Planning may refuse (`0A000`) or raise
/// a fold error as Postgres does at plan time, never an internal error.
fn check_plan(r: &mut Report, c: &Corpus, sql: &str, b: &Bound, described: &[(String, u32, i32)]) {
    match pscale_sql::plan::plan(b) {
        Err(e) if e.code.as_str() == "XX000" => {
            r.fail(c.name, sql, format!("planning failed: {}", e.message))
        }
        Err(_) => {}
        Ok(q) => match q.schema() {
            Err(e) => r.fail(c.name, sql, format!("plan does not validate: {e:?}")),
            Ok(fields) => {
                r.planned += 1;
                let planned: Vec<(u32, i32)> =
                    fields.iter().map(|f| (f.ty.oid(), f.ty.typmod)).collect();
                let want: Vec<(u32, i32)> = described.iter().map(|d| (d.1, d.2)).collect();
                // Folding leaves the branch of a CASE, which knows its modifier where the CASE
                // does not.
                let known = sql.contains("case when true then n end");
                let same = |(p, w): (&(u32, i32), &(u32, i32))| {
                    p == w || (known && p.0 == w.0 && w.1 == -1)
                };
                if planned.len() != want.len() || !planned.iter().zip(&want).all(same) {
                    r.fail(
                        c.name,
                        sql,
                        format!("plan outputs {planned:?}, described {want:?}"),
                    );
                }
            }
        },
    }
}

type Describe = (Vec<(String, u32, i32)>, Vec<u32>);

fn describe(b: &Bound) -> Describe {
    (
        b.columns()
            .iter()
            .map(|c| (c.name.clone(), corpus::built_in(c.ty.oid), c.ty.typmod))
            .collect(),
        b.params.iter().map(|p| p.oid).collect(),
    )
}

/// The top expression of a query's first output column.
fn first_output(b: &Bound) -> Option<&Expr> {
    let Statement::Select { rel, output } = &b.stmt else {
        return None;
    };
    find_column(rel, output.first()?.id)
}

fn find_column(rel: &Rel, id: pscale_sql::ir::ColId) -> Option<&Expr> {
    if let Rel::Project { exprs, .. } = rel
        && let Some((_, e)) = exprs.iter().find(|(c, _)| *c == id)
    {
        return Some(e);
    }
    rel.inputs().into_iter().find_map(|i| find_column(i, id))
}

fn check_oper(r: &mut Report, c: &Corpus, case: &Value) {
    let sql = case["sql"].as_str().unwrap_or_default();
    r.checked += 1;
    match bind(c, sql) {
        Err(e) => check_error(r, c, case, &e),
        Ok(b) => {
            let want = case["oper"].as_array().map(|o| {
                (
                    o[0].as_u64().unwrap_or(0) as u32,
                    o[1].as_u64().unwrap_or(0) as u32,
                )
            });
            let got = match first_output(&b) {
                Some(Expr::Op { oid, ty, .. }) => Some((*oid, ty.oid)),
                _ => None,
            };
            match (want, expected_error(case)) {
                (Some(w), _) if got == Some(w) => {}
                (_, Some((code, m, _))) => r.fail(
                    c.name,
                    sql,
                    format!("resolves {got:?}, Postgres {code} \"{m}\""),
                ),
                (w, None) => r.fail(c.name, sql, format!("resolves {got:?}, Postgres {w:?}")),
            }
        }
    }
}

fn run(names: &[&'static str], label: &str) {
    let mut r = Report::default();
    for name in names {
        let c = load(name);
        for case in &c.cases {
            match case["mode"].as_str() {
                Some("oper") => check_oper(&mut r, &c, case),
                _ => check_describe(&mut r, &c, case),
            }
        }
    }
    r.finish(label, Some(differences()));
}

/// AC-32 and AC-34: result columns and parameter types equal Postgres 17's.
#[test]
fn describe_oracle() {
    run(&["describe"], "describe oracle");
}

/// Postgres's own regression tests for parse analysis (`src/test/regress/sql`), ported by
/// `scripts/pg-oracle.py regress`: every query statement described as Postgres 17 does, or
/// refused as `differences.toml` lists.
#[test]
fn regress_oracle() {
    let names = regress_names();
    assert!(names.len() >= 30, "regress corpora missing");
    run(&names, "regress oracle");
}

/// The corpora under `regress/`, by name.
fn regress_names() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = std::fs::read_dir(oracle_dir().join("regress"))
        .expect("regress corpora")
        .filter_map(|e| {
            let name = e.ok()?.file_name().into_string().ok()?;
            let stem = name.strip_suffix(".sql")?;
            Some(&*Box::leak(format!("regress/{stem}").into_boxed_str()))
        })
        .collect();
    names.sort_unstable();
    names
}

/// AC-30, AC-33 and AC-34: SQLSTATE, message, detail, hint and cursor position equal
/// Postgres 17's.
#[test]
fn error_oracle() {
    run(&["errors"], "error oracle");
}

/// AC-35: every binary operator over every pair of supported types and unknown resolves to
/// Postgres 17's operator and result type, or fails as it does.
#[test]
fn operator_oracle() {
    run(&["operators"], "operator oracle");
}

/// The registry lists only features the corpora meet, so a row cannot outlive its refusal.
#[test]
fn every_difference_row_is_met() {
    let mut r = Report::default();
    let mut names = vec!["describe", "errors", "operators"];
    names.extend(regress_names());
    for name in names {
        let c = load(name);
        for case in &c.cases {
            let sql = case["sql"].as_str().unwrap_or_default();
            if let Err(e) = bind(&c, sql)
                && e.code.as_str() == "0A000"
            {
                let f = e
                    .message
                    .strip_suffix(" is not supported")
                    .unwrap_or(&e.message);
                *r.refused.entry(f.to_string()).or_default() += 1;
            }
        }
    }
    let unmet: Vec<String> = differences()
        .into_keys()
        .filter(|f| !r.refused.contains_key(f))
        .collect();
    assert!(
        unmet.is_empty(),
        "differences.toml rows no corpus statement meets: {unmet:?}"
    );
}

/// The splitter agrees with the recorder on the cases a corpus holds.
#[test]
fn sections_split_like_the_recorder() {
    let s = sections(
        "create table t (a int);\n--# describe\nselect 1\n--# rows after=t\ninsert into t values (1)\n",
    );
    assert_eq!(s.len(), 3);
    assert_eq!(
        (s[0].mode.as_str(), s[0].body.as_str()),
        ("setup", "create table t (a int);")
    );
    assert_eq!(
        (s[2].mode.as_str(), s[2].args.as_str()),
        ("rows", "after=t")
    );
    let s = sections("--# nosetup\n--# oper\nselect 1");
    assert_eq!(
        (s[0].mode.as_str(), s[1].mode.as_str(), s[1].body.as_str()),
        ("nosetup", "oper", "select 1")
    );
}

/// AC-31: 1,000-term chains and 1,000- to 3,000-deep nesting bind as Postgres 17 describes them;
/// nesting past the grammar's stack fails with its `42601` "memory exhausted" at the same
/// position. Run on a thread with [`pscale_sql::STACK_BYTES`], the stack the crate documents,
/// in an optimised build; an unoptimised build's decoder frames are about ten times larger, so
/// it gets 1 GiB of address space instead.
#[test]
fn depth_oracle() {
    deep(|| run(&["depth"], "depth oracle"));
}

/// The condition of a `CHECK` may be as deep.
#[test]
fn a_deep_check_is_read_and_kept() {
    use pscale_exec::scalar::Style;
    use pscale_sql::utility::{Utility, utility};
    deep(|| {
        for condition in [
            format!("{}a{} > 0", "abs(".repeat(3_000), ")".repeat(3_000)),
            vec!["a > 0"; 5_000].join(" or "),
            format!("a{} > 0", " + 1".repeat(3_000)),
        ] {
            let sql = format!("create table t (a int check ({condition}))");
            let parsed = pscale_sql::parse::parse(&sql, true).expect("parses");
            let Ok(Some(Utility::CreateTable(t))) = utility(&parsed[0], &sql) else {
                panic!("not a table")
            };
            let mut new = t.read().expect("reads");
            new.settle("public", <&Style>::default(), None, &mut |_, _| "c".into())
                .expect("settles");
            assert_eq!(new.checks.len(), 1);
            let table = pscale_sql::TableDef {
                id: 1,
                schema: "public".into(),
                name: "t".into(),
                columns: new.columns.clone(),
                primary_key: None,
                indexes: Vec::new(),
                searches: Vec::new(),
                checks: Vec::new(),
                rows: None,
                short: None,
                heap: 0,
                made: None,
                divided: None,
                place: Place::Home,
            };
            let check = pscale_sql::CheckDef {
                id: 2,
                name: "c".into(),
                expr: new.checks[0].expr.clone(),
                no_inherit: false,
                valid: true,
            };
            let shown = |pretty| {
                pscale_sql::shown_check(&table, &check, <&Style>::default(), pretty)
                    .expect("writes")
            };
            assert!(shown(true).len() > 9_000 && shown(false).len() > 9_000);
        }
    });
}

fn deep(f: impl FnOnce() + Send + 'static) {
    let stack = match cfg!(debug_assertions) {
        true => 1 << 30,
        false => pscale_sql::STACK_BYTES,
    };
    std::thread::Builder::new()
        .stack_size(stack)
        .spawn(f)
        .expect("thread")
        .join()
        .expect("deep");
}
