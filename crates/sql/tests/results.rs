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

use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::{Context, collect};
use pscale_exec::plan::{InitValue, PhysicalPlan, Query};
use pscale_exec::scalar::eval::{Env, eval_row};
use pscale_exec::scalar::ops;
use pscale_exec::testgen::source::MemSource;
use pscale_exec::types::Datum;
use pscale_sql::plan::PlanSettings;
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
    settings: &PlanSettings,
) -> Result<(Bound, Vec<Vec<Datum>>), Failure> {
    let failure = |e: pscale_sql::SqlError| Failure {
        code: e.code.as_str().to_string(),
        message: e.message,
    };
    let bound = bind_sql(catalog, &Settings::default(), sql, &[]).map_err(failure)?;
    let q = pscale_sql::plan::plan_with(&bound, settings).map_err(failure)?;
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
            execute(catalog, &mut tables, text, &PlanSettings::default())
                .unwrap_or_else(|e| panic!("setup {text}: {e:?}"));
        }
    }
    tables
}

/// A documented executor difference where Postgres succeeds: numeric holds 38 digits
/// (the executor's spec).
fn known_difference(e: &Failure) -> bool {
    e.code == "22003" && e.message == "value overflows numeric format"
}

/// Every permutation of `0..n`.
fn permutations(n: usize) -> Vec<Vec<usize>> {
    if n == 0 {
        return vec![Vec::new()];
    }
    let mut out = Vec::new();
    for p in permutations(n - 1) {
        for at in 0..=p.len() {
            let mut q = p.clone();
            q.insert(at, n - 1);
            out.push(q);
        }
    }
    out
}

/// Every combination of the `enable_*` settings, then every join order of 2 to 4 relations
/// (AC-38); an order applies to joins of exactly its length.
fn all_settings() -> Vec<PlanSettings> {
    let mut v: Vec<PlanSettings> = (0..16u8)
        .map(|m| PlanSettings {
            indexscan: m & 1 != 0,
            seqscan: m & 2 != 0,
            hashjoin: m & 4 != 0,
            nestloop: m & 8 != 0,
            join_order: None,
        })
        .collect();
    for n in 2..=4 {
        v.extend(permutations(n).into_iter().map(|o| PlanSettings {
            join_order: Some(o),
            ..PlanSettings::default()
        }));
    }
    v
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
    let mut known = Vec::new();
    for case in &c.cases {
        for settings in all_settings() {
            let sql = case["sql"].as_str().unwrap_or_default();
            let args = case["args"].as_str().unwrap_or_default();
            let mut tables = base.clone();
            if settings == PlanSettings::default() {
                checked += 1;
            }
            let got = execute(&c.catalog, &mut tables, sql, &settings);
            match (&got, case.get("error")) {
                (Err(e), Some(want)) => {
                    if Some(e.code.as_str()) != want["code"].as_str()
                        || Some(e.message.as_str()) != want["message"].as_str()
                    {
                        failures.push(format!("{sql}\n    error {e:?}, Postgres {want}"));
                    }
                }
                (Err(e), None) if e.code == "0A000" => {
                    if settings == PlanSettings::default() {
                        unsupported.push(format!("{sql}: {}", e.message));
                    }
                }
                (Err(e), None) if known_difference(e) => {
                    if settings == PlanSettings::default() {
                        known.push(format!("{sql}: {}", e.message));
                    }
                }
                (Err(e), None) => {
                    failures.push(format!("{sql}\n    error {e:?}, Postgres succeeds"))
                }
                (Ok(_), Some(want)) => {
                    failures.push(format!("{sql}\n    succeeds, Postgres {want}"))
                }
                (Ok((bound, rows)), None) => {
                    let ours = text(rows);
                    let theirs = recorded(&case["rows"]);
                    let same = if args.split_whitespace().any(|a| a == "ordered") {
                        ours == theirs
                    } else {
                        sorted(ours.clone()) == sorted(theirs.clone())
                    };
                    if !same {
                        failures.push(format!(
                            "{sql} ({settings:?})\n    rows {ours:?}\n    Postgres {theirs:?}"
                        ));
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
    }
    let summary = format!(
        "result oracle: {checked} checked, {} not yet planned, {} known differences, {} failed",
        unsupported.len(),
        known.len(),
        failures.len()
    );
    let _ = writeln!(
        std::io::stderr(),
        "{summary}\n  not yet planned:\n    {}\n  known differences:\n    {}",
        unsupported.join("\n    "),
        known.join("\n    ")
    );
    assert!(failures.is_empty(), "{summary}:\n{}", failures.join("\n"));
}

/// Every table `p` scans, with the reference tables' rows, as the executor reads them.
fn source(p: &PhysicalPlan, tables: &Tables, into: &mut MemSource, seen: &mut Vec<u64>) {
    if let PhysicalPlan::SeqScan { table, .. }
    | PhysicalPlan::IndexScan { table, .. }
    | PhysicalPlan::PkGet { table, .. } = p
        && !seen.contains(&table.id)
    {
        seen.push(table.id);
        let rows = tables.get(&table.id).map_or(&[][..], Vec::as_slice);
        into.insert(table, rows).expect("rows encode");
    }
    for c in p.children() {
        source(c, tables, into, seen);
    }
}

/// Runs `q` through `pscale-exec`'s operators, init values first.
fn run_exec(q: &Query, tables: &Tables) -> Result<Vec<Vec<Datum>>, Failure> {
    let mut src = MemSource::new();
    let mut seen = Vec::new();
    for v in &q.init {
        if let InitValue::Subquery(p) = v {
            source(p, tables, &mut src, &mut seen);
        }
    }
    source(&q.root, tables, &mut src, &mut seen);
    let budget = MemoryBudget::new(1 << 30);
    let mut init = Vec::with_capacity(q.init.len());
    for v in &q.init {
        let env = Env {
            params: &[],
            init: &init,
        };
        let d = match v {
            InitValue::Expr(e) => eval_row(e, &[], &env)?,
            InitValue::Subquery(p) => {
                let cx = Context { env, source: &src };
                let mut op = pscale_exec::ops::build(p, &budget)?;
                let rows = collect(op.as_mut(), &cx)?;
                if rows.len() > 1 {
                    return Err(Failure {
                        code: "21000".into(),
                        message: "more than one row returned by a subquery used as an expression"
                            .into(),
                    });
                }
                rows.into_iter()
                    .next()
                    .and_then(|r| r.into_iter().next())
                    .unwrap_or(Datum::Null)
            }
        };
        init.push(d);
    }
    let cx = Context {
        env: Env {
            params: &[],
            init: &init,
        },
        source: &src,
    };
    let mut op = pscale_exec::ops::build(&q.root, &budget)?;
    Ok(collect(op.as_mut(), &cx)?)
}

/// AC-37: the result corpus's queries run by `pscale-exec` return Postgres's rows; the ones it
/// does not run yet are counted.
#[test]
fn executor_oracle() {
    let c = corpus::load("results");
    let text_sql =
        std::fs::read_to_string(corpus::oracle_dir().join("results.sql")).expect("corpus");
    let setup = corpus::sections(&text_sql)
        .into_iter()
        .find(|s| s.mode == "setup")
        .map(|s| s.body)
        .unwrap_or_default();
    let base = load(&c.catalog, &setup);
    let (mut ran, mut failures, mut unsupported) = (0, Vec::new(), Vec::new());
    for case in &c.cases {
        let sql = case["sql"].as_str().unwrap_or_default();
        let args = case["args"].as_str().unwrap_or_default();
        let Ok(bound) = bind_sql(&c.catalog, &Settings::default(), sql, &[]) else {
            continue;
        };
        if !matches!(bound.stmt, Statement::Select { .. }) {
            unsupported.push(format!("{sql}: DML"));
            continue;
        }
        // The paths the executor runs today: whole-table scans and nested loops.
        let settings = PlanSettings {
            indexscan: false,
            hashjoin: false,
            ..PlanSettings::default()
        };
        let Ok(q) = pscale_sql::plan::plan_with(&bound, &settings) else {
            continue;
        };
        let got = run_exec(&q, &base);
        match (&got, case.get("error")) {
            (Err(e), _) if e.code == "0A000" => unsupported.push(format!("{sql}: {}", e.message)),
            (Err(e), Some(want)) => {
                ran += 1;
                if Some(e.code.as_str()) != want["code"].as_str() {
                    failures.push(format!(
                        "{sql} ({settings:?})\n    error {e:?}, Postgres {want}"
                    ));
                }
            }
            (Err(e), None) if known_difference(e) => {}
            (Err(e), None) => {
                ran += 1;
                failures.push(format!("{sql}\n    error {e:?}, Postgres succeeds"));
            }
            (Ok(_), Some(want)) => {
                ran += 1;
                failures.push(format!("{sql}\n    succeeds, Postgres {want}"));
            }
            (Ok(rows), None) => {
                ran += 1;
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
            }
        }
    }
    let summary = format!(
        "executor oracle: {ran} ran, {} not run by the executor yet, {} failed",
        unsupported.len(),
        failures.len()
    );
    let _ = writeln!(
        std::io::stderr(),
        "{summary}\n  not run yet:\n    {}",
        unsupported.join("\n    ")
    );
    assert!(failures.is_empty(), "{summary}:\n{}", failures.join("\n"));
}
