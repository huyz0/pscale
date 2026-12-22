//! Expressions without columns, answered by Postgres 17 once and compared
//! from a file after: each line of `fixtures/<name>.tsv` is a query and
//! its answer as text, or `ERROR <sqlstate> <message>`.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;

use pscale_exec::batch::{Batch, Column, Sel};
use pscale_exec::error::Result;
use pscale_exec::eval::{Val, broadcast, eval};
use pscale_exec::expr::Expr;
use pscale_exec::scalar::eval::{Env, eval_row};
use pscale_exec::scalar::ops;
use pscale_exec::testgen::sql;
use pscale_exec::types::Datum;

use super::pg;

/// Like `pg::RUNNER`, with the message after the SQLSTATE.
const RUNNER: &str = r#"
CREATE FUNCTION pg_temp.answer(q text) RETURNS text LANGUAGE plpgsql AS $f$
DECLARE r text;
BEGIN
  EXECUTE q INTO r;
  RETURN coalesce(r, '\N');
EXCEPTION WHEN others THEN RETURN 'ERROR ' || SQLSTATE || ' ' || SQLERRM;
END $f$;
"#;

/// Escapes a tab-separated field.
pub fn esc(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('\t', "\\t")
        .replace('\n', "\\n")
}

/// Undoes [`esc`].
pub fn unesc(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        match (c, c == '\\') {
            (_, true) => match it.next() {
                Some('t') => out.push('\t'),
                Some('n') => out.push('\n'),
                Some(o) => out.push(o),
                None => {}
            },
            (c, _) => out.push(c),
        }
    }
    out
}

fn query(e: &Expr) -> String {
    format!("SELECT CAST({} AS text)", sql::expr(e, &[], &[]))
}

fn show(r: Result<Datum>) -> String {
    match r {
        Err(e) => format!("ERROR {} {}", e.state.code(), e.message),
        Ok(Datum::Null) => "\\N".into(),
        Ok(d) => {
            let mut s = String::new();
            ops::to_text(&d, Default::default(), &mut s);
            s
        }
    }
}

/// `e` with each literal moved to a column of three equal rows.
fn columns(e: &Expr, cols: &mut Vec<Column>) -> Expr {
    let mut sub = |x: &Expr| Box::new(columns(x, cols));
    match e {
        Expr::Literal { value, ty } => {
            cols.push(
                broadcast(value, *ty, 3, Sel::All(3), None).expect("a literal fits its type"),
            );
            Expr::Column(cols.len() - 1)
        }
        Expr::Unary { op, arg } => Expr::Unary {
            op: *op,
            arg: sub(arg),
        },
        Expr::Binary { op, left, right } => Expr::Binary {
            op: *op,
            left: sub(left),
            right: sub(right),
        },
        Expr::Cast { arg, to } => Expr::Cast {
            arg: sub(arg),
            to: *to,
        },
        Expr::Func { func, args } => Expr::Func {
            func: *func,
            args: args.iter().map(|a| *sub(a)).collect(),
        },
        other => unreachable!("no case uses {other:?}"),
    }
}

/// The value of `e` from the batch kernels: its literals are columns of a
/// batch of three equal rows, so nothing is folded or constant.
fn batched(e: &Expr) -> Result<Datum> {
    let mut cols = Vec::new();
    let e = columns(e, &mut cols);
    let b = Batch::new(cols, 3);
    Ok(match eval(&e, &b, Sel::All(3), &Env::default())? {
        Val::Col(c) => c.datum(2),
        Val::Const(d, _) => d,
    })
}

/// Postgres's answers to `queries`, in order.
pub fn answers(conn: &str, queries: &[String]) -> Vec<String> {
    let mut script = String::from(RUNNER);
    for (i, q) in queries.iter().enumerate() {
        let _ = writeln!(
            script,
            "SELECT '#{i}#';\nSELECT pg_temp.answer({});",
            pg::quote(q)
        );
    }
    let out = pg::run(conn, &script);
    let mut answers: Vec<Vec<&str>> = Vec::new();
    for line in out.split('\n') {
        if line == format!("#{}#", answers.len()) {
            answers.push(Vec::new());
        } else if let Some(a) = answers.last_mut() {
            a.push(line);
        }
    }
    assert_eq!(answers.len(), queries.len());
    if let Some(last) = answers.last_mut() {
        last.pop();
    }
    answers.iter().map(|a| a.join("\n")).collect()
}

/// Checks every case against `fixtures/<name>.tsv`, row at a time and as
/// a batch; `PSCALE_RECORD=1` with `PSCALE_PG17` records the file first.
#[allow(dead_code, reason = "each test uses one of the two")]
pub fn check(name: &str, cases: &[Expr]) {
    compare(name, cases, |ours, theirs| ours == theirs);
}

/// [`check`], where the last bits of a float may differ: they are the C
/// library's, whose elementary functions change from version to version.
#[allow(dead_code, reason = "each test uses one of the two")]
pub fn check_near(name: &str, cases: &[Expr]) {
    compare(name, cases, |ours, theirs| {
        let near = |a: f64, b: f64| (a - b).abs() <= a.abs() * 1e-15;
        ours == theirs
            || matches!((ours.parse(), theirs.parse()), (Ok(a), Ok(b))
                if ours.len() > 15 && near(a, b))
    });
}

fn compare(name: &str, cases: &[Expr], same: impl Fn(&str, &str) -> bool) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(format!("{name}.tsv"));
    let queries: Vec<String> = cases.iter().map(query).collect();
    if std::env::var("PSCALE_RECORD").is_ok_and(|v| v == "1") {
        let conn = pg::conninfo().expect("PSCALE_PG17 names a Postgres 17");
        let mut file = String::from("# Recorded from Postgres 17 (PSCALE_RECORD=1).\n");
        for (q, a) in queries.iter().zip(answers(&conn, &queries)) {
            let _ = writeln!(file, "{}\t{}", esc(q), esc(&a));
        }
        std::fs::write(&path, file).expect("fixture written");
    }
    let file = std::fs::read_to_string(&path).expect("record the fixture with PSCALE_RECORD=1");
    let recorded: BTreeMap<String, String> = file
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split_once('\t'))
        .map(|(q, a)| (unesc(q), unesc(a)))
        .collect();
    let mut diffs = Vec::new();
    for (e, q) in cases.iter().zip(&queries) {
        let theirs = recorded
            .get(q)
            .unwrap_or_else(|| panic!("{q} is not recorded: run with PSCALE_RECORD=1"));
        let row = show(eval_row(e, &[], &Env::default()));
        let batch = show(batched(e));
        if !same(&row, theirs) || !same(&batch, theirs) {
            diffs.push(format!(
                "{q}\n  postgres: {theirs}\n  row:      {row}\n  batch:    {batch}"
            ));
        }
    }
    assert!(
        diffs.is_empty(),
        "{} of {} differ:\n{}",
        diffs.len(),
        cases.len(),
        diffs.join("\n")
    );
}
