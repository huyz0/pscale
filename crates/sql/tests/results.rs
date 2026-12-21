//! The result oracle (AC-36): each query of the result corpus planned here and run by the
//! reference evaluator returns Postgres 17's rows, as recorded by `scripts/pg-oracle.py`;
//! DML returns its `RETURNING` rows and leaves the table as Postgres left it.

#[path = "support/corpus.rs"]
#[allow(
    dead_code,
    reason = "the result oracle reads the corpus, not the difference registry"
)]
mod corpus;
#[path = "support/refeval.rs"]
mod refeval;

use std::io::Write as _;

use pscale_exec::scalar::ops;
use pscale_exec::types::Datum;
use pscale_sql::{Bound, MemCatalog, Settings, Statement, bind_sql};
use refeval::{Failure, Tables};
use serde_json::Value;

/// A row as text, Postgres's output form, `None` for null.
type TextRow = Vec<Option<String>>;

fn text(rows: &[Vec<Datum>]) -> Vec<TextRow> {
    rows.iter()
        .map(|r| {
            r.iter()
                .map(|d| {
                    (!d.is_null()).then(|| {
                        let mut s = String::new();
                        ops::output(d, &mut s);
                        s
                    })
                })
                .collect()
        })
        .collect()
}

fn recorded(v: &Value) -> Vec<TextRow> {
    v.as_array()
        .map(|rows| {
            rows.iter()
                .map(|r| {
                    r.as_array()
                        .map(|c| c.iter().map(|x| x.as_str().map(str::to_string)).collect())
                        .unwrap_or_default()
                })
                .collect()
        })
        .unwrap_or_default()
}

fn sorted(mut rows: Vec<TextRow>) -> Vec<TextRow> {
    rows.sort();
    rows
}

/// Binds, plans and runs `sql` over `tables`.
fn execute(
    catalog: &MemCatalog,
    tables: &mut Tables,
    sql: &str,
) -> Result<(Bound, Vec<Vec<Datum>>), Failure> {
    let failure = |e: pscale_sql::SqlError| Failure {
        code: e.code.as_str().to_string(),
        message: e.message,
    };
    let bound = bind_sql(catalog, &Settings::default(), sql, &[]).map_err(failure)?;
    let q = pscale_sql::plan::plan(&bound).map_err(failure)?;
    let rows = refeval::run(&q, tables, &[])?;
    Ok((bound, rows))
}

/// The table a DML statement writes, for `after=`.
fn table_id(b: &Bound) -> Option<u64> {
    match &b.stmt {
        Statement::Insert { table, .. }
        | Statement::Update { table, .. }
        | Statement::Delete { table, .. } => Some(u64::from(table.id)),
        Statement::Select { .. } => None,
    }
}

/// Loads the setup's `INSERT`s.
fn load(catalog: &MemCatalog, setup: &str) -> Tables {
    let mut tables = Tables::new();
    let stmts = pscale_sql::parse::parse(setup, true).expect("setup parses");
    for s in stmts {
        let at = usize::try_from(s.stmt_location).unwrap_or(0);
        let len = usize::try_from(s.stmt_len).unwrap_or(0);
        let text = if len == 0 {
            &setup[at..]
        } else {
            &setup[at..at + len]
        };
        if text.trim_start().to_lowercase().starts_with("insert") {
            execute(catalog, &mut tables, text).unwrap_or_else(|e| panic!("setup {text}: {e:?}"));
        }
    }
    tables
}

#[test]
fn result_oracle() {
    let c = corpus::load("results");
    let text_sql =
        std::fs::read_to_string(corpus::oracle_dir().join("results.sql")).expect("corpus");
    let setup = corpus::sections(&text_sql)
        .into_iter()
        .find(|s| s.mode == "setup")
        .map(|s| s.body)
        .unwrap_or_default();
    let base = load(&c.catalog, &setup);
    let (mut checked, mut failures, mut unsupported) = (0, Vec::new(), Vec::new());
    for case in &c.cases {
        let sql = case["sql"].as_str().unwrap_or_default();
        let args = case["args"].as_str().unwrap_or_default();
        let mut tables = base.clone();
        checked += 1;
        let got = execute(&c.catalog, &mut tables, sql);
        match (&got, case.get("error")) {
            (Err(e), Some(want)) => {
                if Some(e.code.as_str()) != want["code"].as_str()
                    || Some(e.message.as_str()) != want["message"].as_str()
                {
                    failures.push(format!("{sql}\n    error {e:?}, Postgres {want}"));
                }
            }
            (Err(e), None) if e.code == "0A000" => {
                unsupported.push(format!("{sql}: {}", e.message))
            }
            (Err(e), None) => failures.push(format!("{sql}\n    error {e:?}, Postgres succeeds")),
            (Ok(_), Some(want)) => failures.push(format!("{sql}\n    succeeds, Postgres {want}")),
            (Ok((bound, rows)), None) => {
                let ours = text(rows);
                let theirs = recorded(&case["rows"]);
                let same = if args.split_whitespace().any(|a| a == "ordered") {
                    ours == theirs
                } else {
                    sorted(ours.clone()) == sorted(theirs.clone())
                };
                if !same {
                    failures.push(format!("{sql}\n    rows {ours:?}\n    Postgres {theirs:?}"));
                }
                if let (Some(after), Some(id)) = (case.get("after"), table_id(bound)) {
                    let ours = sorted(text(tables.get(&id).map_or(&[][..], Vec::as_slice)));
                    let theirs = sorted(recorded(after));
                    if ours != theirs {
                        failures.push(format!(
                            "{sql}\n    table after {ours:?}\n    Postgres {theirs:?}"
                        ));
                    }
                }
            }
        }
    }
    let summary = format!(
        "result oracle: {checked} checked, {} not yet planned, {} failed",
        unsupported.len(),
        failures.len()
    );
    let _ = writeln!(
        std::io::stderr(),
        "{summary}\n  not yet planned:\n    {}",
        unsupported.join("\n    ")
    );
    assert!(failures.is_empty(), "{summary}:\n{}", failures.join("\n"));
}
