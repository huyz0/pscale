//! Differential fuzzing of expressions (AC-66, the expression half): random
//! typed expressions over random tables, on Postgres 17 and on the
//! executor's vectorized kernels. Needs `PSCALE_PG17` (a connection string
//! to Postgres 17). Run with `--ignored`.

mod common;

use common::pg;
use pscale_exec::batch::Sel;
use pscale_exec::eval::{Val, eval};
use pscale_exec::scalar::eval::{Env, eval_row};
use pscale_exec::scalar::ops;
use pscale_exec::testgen::sql;
use pscale_exec::testgen::{Rng, random_batch, random_expr};
use pscale_exec::types::{Datum, SqlType};

const EXPRS_PER_TABLE: usize = 40;

/// The executor's answer per row: text as `::text` prints it, or the error
/// with its message.
fn ours(
    e: &pscale_exec::expr::Expr,
    batch: &pscale_exec::batch::Batch,
    schema: &[pscale_exec::types::Field],
) -> (Vec<String>, String) {
    let env = Env::default();
    let failed = |err: pscale_exec::error::ExecError| {
        (
            vec![format!("ERROR {}", err.state.code())],
            err.message.to_string(),
        )
    };
    let folded = match e.lower_in_lists().fold(schema) {
        Ok(f) => f,
        Err(err) => return failed(err),
    };
    match eval(&folded, batch, Sel::All(batch.len), &env) {
        Err(err) => failed(err),
        Ok(v) => {
            let col = match v {
                Val::Col(c) => c.into_owned(),
                Val::Const(d, ty) => {
                    pscale_exec::eval::broadcast(&d, ty, batch.len, Sel::All(batch.len), None)
                        .unwrap()
                }
            };
            let rows = (0..batch.len)
                .map(|i| {
                    let d = col.datum(i);
                    if d.is_null() {
                        "\\N".to_string()
                    } else {
                        let mut s = String::new();
                        ops::to_text(&d, Default::default(), &mut s);
                        s
                    }
                })
                .collect();
            (rows, String::new())
        }
    }
}

/// Error codes the row-at-a-time evaluator raises on some row: when both
/// sides fail, Postgres's code must be one of them (rows fail in a
/// different order once evaluation is vectorized).
fn row_errors(e: &pscale_exec::expr::Expr, batch: &pscale_exec::batch::Batch) -> Vec<String> {
    (0..batch.len)
        .filter_map(|i| {
            let row: Vec<Datum> = batch.columns.iter().map(|c| c.datum(i)).collect();
            eval_row(e, &row, &Env::default())
                .err()
                .map(|x| format!("ERROR {}", x.state.code()))
        })
        .collect()
}

fn fuzz(seeds: std::ops::Range<u64>) -> (usize, usize, Vec<String>) {
    let conn = pg::conninfo().expect("PSCALE_PG17 names a Postgres 17");
    let mut cases = 0;
    let mut diffs = Vec::new();
    let mut explained = 0;
    for seed in seeds {
        let mut rng = Rng::new(seed);
        let n = 1 + rng.below(30) as usize;
        let (schema, batch) = random_batch(&mut rng, n);
        let rows: Vec<Vec<Datum>> = (0..n).map(|i| batch.row(i)).collect();
        let mut script = String::from(pg::RUNNER);
        script.push_str(&sql::table("t", &schema, &rows));
        let mut exprs = Vec::new();
        while exprs.len() < EXPRS_PER_TABLE {
            let ty = rng.pick(&[
                SqlType::BOOL,
                SqlType::INT4,
                SqlType::INT8,
                SqlType::FLOAT8,
                SqlType::TEXT,
                SqlType::INT2,
                SqlType::NUMERIC,
            ]);
            let e = random_expr(&mut rng, &schema, ty, 3);
            let q = format!(
                "SELECT CAST({} AS text) FROM t ORDER BY rid",
                sql::expr(&e, &schema, &[])
            );
            script.push_str(&format!(
                "SELECT '#{}';\nSELECT * FROM pg_temp.run({});\n",
                exprs.len(),
                pg::quote(&q)
            ));
            exprs.push((e, q));
        }
        let out = pg::run(&conn, &script);
        let mut blocks: Vec<Vec<String>> = Vec::new();
        for line in out.lines() {
            if line.starts_with('#') {
                blocks.push(Vec::new());
            } else if let Some(b) = blocks.last_mut() {
                b.push(line.to_string());
            }
        }
        assert_eq!(blocks.len(), exprs.len(), "seed {seed}: output blocks");
        for ((e, q), theirs) in exprs.iter().zip(blocks) {
            cases += 1;
            let (mine, message) = ours(e, &batch, &schema);
            let pg_err = theirs.iter().find(|l| l.starts_with("ERROR "));
            let agree = match (pg_err, mine.first().filter(|l| l.starts_with("ERROR "))) {
                (Some(p), Some(m)) => p == m || row_errors(e, &batch).contains(p),
                (None, None) => mine == theirs,
                _ => false,
            };
            // The executor's numeric is an i128 (OQ-53): a value past 38
            // digits, final or intermediate, fails where Postgres's goes on.
            if !agree && message == "value overflows numeric format" {
                explained += 1;
                continue;
            }
            if !agree {
                diffs.push(format!(
                    "seed {seed}: {q}\n  postgres: {theirs:?}\n  pscale:   {mine:?}"
                ));
            }
        }
    }
    (cases, explained, diffs)
}

#[test]
#[ignore = "needs Postgres 17: PSCALE_PG17"]
#[expect(
    clippy::print_stderr,
    reason = "a manual oracle run reports what differed and its counts"
)]
fn expressions_match_postgres() {
    let seeds: u64 = std::env::var("PSCALE_FUZZ_SEEDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(50);
    let (cases, explained, diffs) = fuzz(0..seeds);
    for d in diffs.iter().take(20) {
        eprintln!("{d}");
    }
    assert!(
        diffs.is_empty(),
        "{} of {cases} expressions differ from Postgres",
        diffs.len()
    );
    eprintln!(
        "{cases} expressions: all match Postgres 17 but {explained} past numeric's 38 digits"
    );
}
