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
#[path = "support/resultkit.rs"]
mod resultkit;

use std::io::Write as _;

use pscale_exec::memory::MemoryBudget;
use pscale_exec::plan::{PhysicalPlan, Query};
use pscale_exec::scalar::eval::Env;
use pscale_exec::testgen::source::MemSource;
use pscale_exec::types::Datum;
use pscale_sql::plan::PlanSettings;
use pscale_sql::{Settings, Statement, bind_sql};
use refeval::{Failure, Tables};
use resultkit::{execute, known_difference, recorded, sorted, table_id, text};

/// Checks the statements a stage does not run yet against the list at `path` (relative to the
/// crate), so a refusal that appears is a failure, not a count. `PSCALE_SQL_PIN=1` rewrites it.
fn pinned(path: &str, got: &[String]) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(path);
    let mut got: Vec<String> = got.iter().map(|s| s.replace('\n', " ")).collect();
    got.sort();
    got.dedup();
    let text = got.iter().map(|s| format!("{s}\n")).collect::<String>();
    if std::env::var_os("PSCALE_SQL_PIN").is_some() {
        std::fs::write(&path, &text).expect("write the pinned list");
        return;
    }
    let want = std::fs::read_to_string(&path).unwrap_or_default();
    let want: Vec<&str> = want.lines().collect();
    let new: Vec<&String> = got.iter().filter(|s| !want.contains(&s.as_str())).collect();
    let gone: Vec<&&str> = want
        .iter()
        .filter(|s| !got.iter().any(|g| g == **s))
        .collect();
    assert!(
        new.is_empty() && gone.is_empty(),
        "{}: newly refused {new:#?}\nnow run {gone:#?}\n(PSCALE_SQL_PIN=1 rewrites the list)",
        path.display()
    );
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
            feedback: true,
            join_order: None,
            fragments: true,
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
    let (c, base) = resultkit::base();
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
                (Err(e), None) if known_difference(sql, e) => {
                    if settings == PlanSettings::default() {
                        known.push(format!("{sql}: {}", e.message));
                    }
                }
                (Err(e), None) => {
                    failures.push(format!("{sql}\n    error {e:?}, Postgres succeeds"))
                }
                (Ok(_), Some(_)) if resultkit::plan_dependent(sql, settings.indexscan) => {}
                (Ok(_), Some(_)) if resultkit::folded_together(sql) => {}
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
    pinned("tests/oracle/not-planned.txt", &unsupported);
}

/// Every table `p` scans, with the reference tables' rows, as the executor reads them.
fn source(p: &PhysicalPlan, tables: &Tables, into: &mut MemSource, seen: &mut Vec<u64>) {
    if let PhysicalPlan::SeqScan { table, .. }
    | PhysicalPlan::IndexScan { table, .. }
    | PhysicalPlan::IndexProbe { table, .. }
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
        v.plans()
            .for_each(|p| source(p, tables, &mut src, &mut seen));
    }
    source(&q.root, tables, &mut src, &mut seen);
    let budget = MemoryBudget::new(1 << 30);
    let env = Env {
        params: &[],
        init: pscale_exec::scalar::eval::Init::Values(&[]),
        style: Default::default(),
        now: Some(refeval::NOW),
        session: None,
        budget: None,
        patterns: None,
    };
    Ok(pscale_exec::ops::run_query(q, &budget, env, &src)?)
}

/// AC-37: the result corpus's queries run by `pscale-exec` return Postgres's rows; the ones it
/// does not run yet are pinned in `tests/oracle/not-run.txt`.
#[test]
fn executor_oracle() {
    let (c, base) = resultkit::base();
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
        let got = match pscale_sql::plan::plan_with(&bound, &settings) {
            Ok(q) => run_exec(&q, &base),
            Err(e) => Err(Failure {
                code: e.code.as_str().to_string(),
                message: e.message.clone(),
            }),
        };
        match (&got, case.get("error")) {
            (Err(e), want)
                if e.code == "0A000"
                    && want.is_none_or(|w| w["message"].as_str() != Some(e.message.as_str())) =>
            {
                unsupported.push(format!("{sql}: {}", e.message))
            }
            (Err(e), Some(want)) => {
                ran += 1;
                if Some(e.code.as_str()) != want["code"].as_str() {
                    failures.push(format!(
                        "{sql} ({settings:?})\n    error {e:?}, Postgres {want}"
                    ));
                }
            }
            (Err(e), None) if known_difference(sql, e) => {}
            (Err(e), None) => {
                ran += 1;
                failures.push(format!("{sql}\n    error {e:?}, Postgres succeeds"));
            }
            (Ok(_), Some(_)) if resultkit::plan_dependent(sql, false) => ran += 1,
            (Ok(_), Some(_)) if resultkit::folded_together(sql) => ran += 1,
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
    pinned("tests/oracle/not-run.txt", &unsupported);
}
