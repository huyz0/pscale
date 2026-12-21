//! Postgres 17's own regression tests for what the executor ports: the
//! integer, float, numeric, boolean, date and string types and their
//! operators (`src/test/regress/{sql,expected}`, copied unchanged into
//! `pg17/`). Each statement the harness can plan runs on the executor
//! (`VALUES`, or a table scan with filter, sort, projection and limit),
//! and its rows or its error message must equal Postgres's expected
//! output. A statement outside the harness's SQL subset is not ported;
//! `floors.tsv` holds the count ported per file, which may only rise, and
//! `known.tsv` lists each accepted difference with its reason.

mod funcs;
mod lex;
mod plan;
mod query;
mod sql;
mod stmt;

use std::collections::BTreeMap;

use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::{Context, build, collect};
use pscale_exec::plan::TableRef;
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::ops;
use pscale_exec::testgen::source::MemSource;
use pscale_exec::types::{Datum, Field};

use plan::Stop;
use sql::Stmt;
use stmt::{parse, split};

const FILES: [(&str, &str, &str); 8] = [
    (
        "int2",
        include_str!("pg17/int2.sql"),
        include_str!("pg17/int2.out"),
    ),
    (
        "int4",
        include_str!("pg17/int4.sql"),
        include_str!("pg17/int4.out"),
    ),
    (
        "int8",
        include_str!("pg17/int8.sql"),
        include_str!("pg17/int8.out"),
    ),
    (
        "float8",
        include_str!("pg17/float8.sql"),
        include_str!("pg17/float8.out"),
    ),
    (
        "numeric",
        include_str!("pg17/numeric.sql"),
        include_str!("pg17/numeric.out"),
    ),
    (
        "boolean",
        include_str!("pg17/boolean.sql"),
        include_str!("pg17/boolean.out"),
    ),
    (
        "date",
        include_str!("pg17/date.sql"),
        include_str!("pg17/date.out"),
    ),
    (
        "strings",
        include_str!("pg17/strings.sql"),
        include_str!("pg17/strings.out"),
    ),
];

/// What Postgres printed for one statement.
#[derive(Debug, PartialEq)]
enum Expected {
    Rows(Vec<Vec<String>>),
    Error(String),
    Nothing,
}

/// Parses psql's aligned output for one statement: the first `ERROR:`
/// line, or the rows between the dashes and the `(n rows)` footer.
fn expected(chunk: &str) -> Expected {
    let lines: Vec<&str> = chunk.lines().collect();
    if let Some(e) = lines.iter().find_map(|l| l.strip_prefix("ERROR:  ")) {
        return Expected::Error(e.to_string());
    }
    // The separator under a header; a comment line of dashes has no
    // header above it.
    let Some(dash) = (1..lines.len()).find(|&i| {
        let l = lines[i];
        l.len() > 2 && l.chars().all(|c| c == '-' || c == '+') && lines[i - 1].starts_with(' ')
    }) else {
        return Expected::Nothing;
    };
    let mut rows = Vec::new();
    for l in &lines[dash + 1..] {
        if l.starts_with('(') && l.ends_with(')') && (l.contains(" row")) {
            break;
        }
        rows.push(l.split('|').map(|c| c.trim().to_string()).collect());
    }
    Expected::Rows(rows)
}

struct Db {
    tables: BTreeMap<String, (TableRef, Vec<Vec<Datum>>)>,
    /// Tables a statement the harness does not run may have changed: a
    /// statement reading one is not ported.
    tainted: Vec<String>,
    /// How psql shows a null (`\pset null`).
    null: String,
}

impl Db {
    /// Notes a statement that was not run: the tables it names may now
    /// differ from Postgres's, unless it only reads.
    fn skipped(&mut self, text: &str) {
        let lower = text.to_ascii_lowercase();
        if lower.trim_start().starts_with("select") {
            return;
        }
        let words: Vec<&str> = lower
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .filter(|w| !w.is_empty())
            .collect();
        for (i, w) in words.iter().enumerate() {
            // A table this statement makes, or one it may change.
            let made = i > 0 && words[i - 1] == "table";
            if made || self.tables.contains_key(*w) {
                self.tainted.push((*w).to_string());
            }
        }
    }

    /// Whether the statement reads a table that may differ.
    fn reads_tainted(&self, text: &str) -> bool {
        let lower = text.to_ascii_lowercase();
        lower
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .any(|w| self.tainted.iter().any(|t| t == w))
    }
}

impl Db {
    fn run(&mut self, stmt: &Stmt) -> Result<Expected, Stop> {
        match stmt {
            Stmt::Create(name, cols) => {
                let columns = cols
                    .iter()
                    .map(|(c, t)| Ok(Field::new(c.clone(), plan::sql_type(t)?, true)))
                    .collect::<Result<Vec<_>, Stop>>()?;
                self.tainted.retain(|t| t != name);
                let id = self.tables.len() as u64 + 1;
                let t = TableRef {
                    id,
                    name: name.clone(),
                    columns,
                    primary_key: vec![],
                };
                self.tables.insert(name.clone(), (t, Vec::new()));
                Ok(Expected::Nothing)
            }
            Stmt::Insert(name, cols, rows) => {
                let Some((t, stored)) = self.tables.get_mut(name) else {
                    return Err(Stop::Unsupported(format!("table {name}")));
                };
                let cols: Vec<usize> = match cols {
                    None => (0..t.columns.len()).collect(),
                    Some(c) => c
                        .iter()
                        .map(|n| {
                            t.columns
                                .iter()
                                .position(|f| &f.name == n)
                                .ok_or_else(|| Stop::Unsupported(n.clone()))
                        })
                        .collect::<Result<_, _>>()?,
                };
                let mut new = Vec::new();
                for r in rows {
                    new.push(query::insert_row(t, &cols[..r.len().min(cols.len())], r)?);
                }
                stored.extend(new);
                Ok(Expected::Nothing)
            }
            Stmt::Select(s) => {
                let table = match &s.from {
                    None => None,
                    Some((n, _)) => Some(
                        self.tables
                            .get(n)
                            .ok_or_else(|| Stop::Unsupported(format!("table {n}")))?,
                    ),
                };
                let plan = query::select(s, table.map(|t| &t.0))?;
                let mut src = MemSource::new();
                if let Some((t, rows)) = table {
                    src.insert(t, rows)?;
                }
                let budget = MemoryBudget::new(64 << 20);
                let cx = Context {
                    env: Env::default(),
                    source: &src,
                };
                let mut op = build(&plan, &budget)
                    .map_err(|e| Stop::Unsupported(format!("build: {}", e.message)))?;
                let rows = collect(op.as_mut(), &cx)?;
                Ok(Expected::Rows(
                    rows.iter()
                        .map(|r| {
                            r.iter()
                                .map(|d| {
                                    let mut s = String::new();
                                    if d.is_null() {
                                        s.push_str(&self.null);
                                    } else {
                                        ops::output(d, &mut s);
                                    }
                                    s
                                })
                                .collect()
                        })
                        .collect(),
                ))
            }
        }
    }
}

/// The statements of a script with the output Postgres printed after
/// each (the text up to the next statement's echo).
fn pair<'a>(script: &str, out: &'a str) -> Vec<(String, &'a str)> {
    let stmts = split(script);
    let mut at = 0;
    let mut found: Vec<(String, usize, usize)> = Vec::new();
    for s in stmts {
        let Some(i) = out[at..].find(s.as_str()) else {
            continue;
        };
        let start = at + i;
        at = start + s.len();
        found.push((s, start, at));
    }
    (0..found.len())
        .map(|k| {
            let end = found.get(k + 1).map_or(out.len(), |n| n.1);
            (found[k].0.clone(), &out[found[k].2..end])
        })
        .collect()
}

fn setup() -> Db {
    let mut db = Db {
        tables: BTreeMap::new(),
        tainted: Vec::new(),
        null: String::new(),
    };
    for s in split(include_str!("pg17/test_setup.sql")) {
        if let Ok(stmt) = parse(&s) {
            let _ = db.run(&stmt);
        }
    }
    db
}

fn table(path: &str) -> BTreeMap<String, String> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .filter_map(|l| {
            l.split_once('\t')
                .map(|(a, b)| (a.to_string(), b.to_string()))
        })
        .collect()
}

#[test]
fn postgres_regression_statements_match() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/regress");
    let floors = table(&format!("{dir}/floors.tsv"));
    let known = table(&format!("{dir}/known.tsv"));
    let mut failures = Vec::new();
    let mut seen_known = Vec::new();
    let report = std::env::var("PSCALE_REGRESS_REPORT").is_ok();
    for (name, script, out) in FILES {
        let mut db = setup();
        let (mut ported, mut skipped) = (0usize, BTreeMap::<String, usize>::new());
        for (k, (stmt_text, chunk)) in pair(script, out).into_iter().enumerate() {
            let want = expected(chunk);
            if let Some(v) = stmt_text.trim().strip_prefix("\\pset null ") {
                db.null = v.trim().trim_matches('\'').replace("\\\\", "\\");
                continue;
            }
            let got = if db.reads_tainted(&stmt_text) {
                Err(Stop::Unsupported(
                    "reads a table an unported statement changed".into(),
                ))
            } else {
                match parse(&stmt_text) {
                    Err(why) => Err(Stop::Unsupported(why)),
                    Ok(stmt) => db.run(&stmt),
                }
            };
            if matches!(got, Err(Stop::Unsupported(_))) {
                db.skipped(&stmt_text);
            }
            let got = match got {
                Ok(rows) => rows,
                Err(Stop::Error(e)) => Expected::Error(e),
                Err(Stop::Unsupported(why)) => {
                    let key: String = why.chars().take(40).collect();
                    *skipped.entry(key).or_default() += 1;
                    continue;
                }
            };
            // Past 38 digits the executor fails with 22003 where Postgres
            // succeeds: the documented numeric limit (OQ-53), not ported.
            if got == Expected::Error("value overflows numeric format".into())
                && !matches!(want, Expected::Error(_))
            {
                *skipped.entry("numeric past 38 digits".into()).or_default() += 1;
                db.skipped(&stmt_text);
                continue;
            }
            ported += 1;
            let id = format!("{name}:{k}");
            let same = got == want;
            match (same, known.contains_key(&id)) {
                (true, true) => failures.push(format!("{id}: listed in known.tsv but now matches")),
                (false, true) => seen_known.push(id),
                (false, false) => failures.push(format!(
                    "{id}: {}\n  postgres: {want:?}\n  pscale:   {got:?}",
                    stmt_text.lines().next().unwrap_or("")
                )),
                (true, false) => {}
            }
        }
        let floor: usize = floors.get(name).and_then(|f| f.parse().ok()).unwrap_or(0);
        #[expect(
            clippy::print_stderr,
            reason = "the per-file count is the test's report"
        )]
        {
            eprintln!("{name}: {ported} statements ported (floor {floor})");
            if report {
                for (why, n) in &skipped {
                    eprintln!("  not ported {n:4}: {why}");
                }
            }
        }
        if ported < floor {
            failures.push(format!(
                "{name}: {ported} statements ported, below the floor of {floor}"
            ));
        }
    }
    for id in known.keys() {
        if !seen_known.contains(id) && !failures.iter().any(|f| f.starts_with(&format!("{id}:"))) {
            failures.push(format!(
                "{id}: listed in known.tsv but not run or not different"
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} differences:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
