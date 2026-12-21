//! The oracle tests: describe, error and operator answers against fixtures recorded from
//! Postgres 17 by `scripts/pg-oracle.py record` (AC-30, AC-32 to AC-35).
//!
//! A fixture holds the hash of the corpus it was recorded from, so an edited corpus with an old
//! fixture fails here until it is re-recorded. Errors Postgres raises while converting a
//! literal at parse analysis are raised here at execution start (OQ-52): for the codes in
//! [`DEFERRED`] the binder must accept the statement, and the result oracle checks the error
//! itself. Every other code, class 22 included, must match here.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};

/// The literal-conversion errors Postgres raises at parse analysis and pscale at execution
/// start: invalid text representation, out of range, invalid datetime format, datetime field
/// out of range.
const DEFERRED: [&str; 4] = ["22P02", "22003", "22007", "22008"];

use pscale_sql::ir::{Expr, Rel};
use pscale_sql::{Bound, MemCatalog, Settings, SqlError, Statement, bind_sql};
use serde_json::Value;

fn oracle_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/oracle")
}

/// One corpus section, as `scripts/pg-oracle.py` splits it.
struct Section {
    mode: String,
    args: String,
    body: String,
}

fn sections(text: &str) -> Vec<Section> {
    let mut out = Vec::new();
    for (i, part) in text.split("\n--#").enumerate() {
        let part = part.trim_matches('\n');
        if i == 0 && !text.starts_with("--#") {
            out.push(Section {
                mode: "setup".into(),
                args: String::new(),
                body: part.into(),
            });
            continue;
        }
        let part = if i == 0 { &part["--#".len()..] } else { part };
        let (head, body) = part.split_once('\n').unwrap_or((part, ""));
        let mut words = head.split_whitespace();
        let mode = words.next().unwrap_or("rows").to_string();
        let args = words.collect::<Vec<_>>().join(" ");
        out.push(Section {
            mode,
            args,
            body: body.trim().into(),
        });
    }
    out
}

fn corpus_hash(secs: &[Section]) -> String {
    let mut text = Vec::new();
    for s in secs {
        for part in [&s.mode, &s.args, &s.body] {
            text.extend_from_slice(part.as_bytes());
            text.push(0);
        }
    }
    pscale_crypto::sha256(&text)
        .iter()
        .fold(String::new(), |mut h, b| {
            let _ = write!(h, "{b:02x}");
            h
        })
}

/// A corpus, its schema and its fixture's cases, checked fresh.
struct Corpus {
    name: &'static str,
    catalog: MemCatalog,
    cases: Vec<Value>,
}

fn load(name: &'static str) -> Corpus {
    let dir = oracle_dir();
    let text = std::fs::read_to_string(dir.join(format!("{name}.sql"))).expect("corpus");
    let fixture: Value = serde_json::from_str(
        &std::fs::read_to_string(dir.join(format!("{name}.json"))).expect("fixture"),
    )
    .expect("fixture json");
    let secs = sections(&text);
    assert_eq!(
        fixture["corpus_sha256"].as_str(),
        Some(corpus_hash(&secs).as_str()),
        "{name}.json is stale: run scripts/pg-oracle.py record against Postgres 17"
    );
    let version = fixture["server_version"].as_i64().unwrap_or(0);
    assert!(
        (170_000..180_000).contains(&version),
        "{name}.json was recorded from Postgres {version}, not 17"
    );
    let mut catalog = MemCatalog::new();
    for s in secs.iter().filter(|s| s.mode == "setup") {
        catalog.apply_ddl(&s.body).expect("setup DDL");
    }
    let cases = fixture["cases"].as_array().expect("cases").clone();
    let recorded: Vec<&Section> = secs
        .iter()
        .filter(|s| s.mode != "setup" && s.mode != "nosetup")
        .collect();
    assert_eq!(cases.len(), recorded.len(), "{name}: one case per section");
    Corpus {
        name,
        catalog,
        cases,
    }
}

/// The features `differences.toml` lists.
fn differences() -> BTreeMap<String, usize> {
    let text =
        std::fs::read_to_string(oracle_dir().join("differences.toml")).expect("differences.toml");
    text.lines()
        .filter_map(|l| l.trim().strip_prefix("feature = \""))
        .map(|f| (f.trim_end_matches('"').to_string(), 0))
        .collect()
}

/// What the tests saw, gathered across corpora so one run lists every mismatch.
#[derive(Default)]
struct Report {
    checked: usize,
    deferred: usize,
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
            "{label}: {} checked, {} literal conversions deferred to execution, {} refused (0A000), {} failed",
            self.checked,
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

fn expected_error(case: &Value) -> Option<(&str, &str, Option<u64>)> {
    let e = case.get("error")?;
    Some((
        e["code"].as_str()?,
        e["message"].as_str()?,
        e["position"].as_u64(),
    ))
}

/// Compares one error; a refusal counts towards its registry row.
///
/// A refusal stands in for Postgres's answer only where Postgres accepts the statement (or
/// fails converting a literal, which happens at execution here): where Postgres rejects it,
/// the binder must reject it the same way before it refuses.
fn check_error(
    r: &mut Report,
    c: &Corpus,
    sql: &str,
    got: &SqlError,
    want: Option<(&str, &str, Option<u64>)>,
) {
    let pg_rejects = want.is_some_and(|(code, _, _)| !DEFERRED.contains(&code));
    if got.code.as_str() == "0A000" && !pg_rejects {
        let feature = got
            .message
            .strip_suffix(" is not supported")
            .unwrap_or(&got.message);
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
            } else if code == "42601" && position.map(|p| p as u32) != got.position {
                r.fail(
                    c.name,
                    sql,
                    format!(
                        "syntax error at {:?}, Postgres at {position:?}",
                        got.position
                    ),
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
            (Err(e), w) => check_error(r, c, sql, &e, w),
            (Ok(_), _) => {}
        }
        return;
    }
    match (bind(c, sql), want) {
        (Ok(_), Some((code, _, _))) if DEFERRED.contains(&code) => r.deferred += 1,
        (Ok(b), Some((code, m, _))) => r.fail(
            c.name,
            sql,
            format!("binds as {:?}, Postgres {code} \"{m}\"", describe(&b)),
        ),
        (Err(e), w) => check_error(r, c, sql, &e, w),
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
                            col[1].as_u64().unwrap_or_default() as u32,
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
        }
    }
}

type Describe = (Vec<(String, u32, i32)>, Vec<u32>);

fn describe(b: &Bound) -> Describe {
    (
        b.columns()
            .iter()
            .map(|c| (c.name.clone(), c.ty.oid, c.ty.typmod))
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
        Err(e) => check_error(r, c, sql, &e, expected_error(case)),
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

/// AC-30, AC-33 and AC-34: SQLSTATE and message equal Postgres 17's; syntax errors at the same
/// position.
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
    for name in ["describe", "errors", "operators"] {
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
    let stack = if cfg!(debug_assertions) {
        1 << 30
    } else {
        pscale_sql::STACK_BYTES
    };
    std::thread::Builder::new()
        .stack_size(stack)
        .spawn(|| run(&["depth"], "depth oracle"))
        .expect("thread")
        .join()
        .expect("depth oracle");
}
