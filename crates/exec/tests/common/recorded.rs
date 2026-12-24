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
use pscale_exec::memory::MemoryBudget;
use pscale_exec::scalar::eval::{Env, Patterns, eval_row};
use pscale_exec::scalar::{Style, ops};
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

/// 2026-12-22 12:00 UTC. A `timetz` in the session's zone is by its offset
/// now, so cases with one are recorded in a December, or in zones without
/// daylight time.
const NOW: i64 = (9_852 * 24 + 12) * 3_600_000_000;

/// Cases that run under some settings.
pub struct Session {
    /// The statements that set them, for Postgres.
    pub set: String,
    /// The same settings.
    pub style: Style,
    /// What runs under them.
    pub cases: Vec<Expr>,
}

fn show(r: Result<Datum>, style: &Style) -> String {
    match r {
        Err(e) => format!("ERROR {} {}", e.state.code(), e.message),
        Ok(Datum::Null) => "\\N".into(),
        Ok(d) => {
            let mut s = String::new();
            ops::to_text(&d, style, &mut s);
            s
        }
    }
}

/// The queries of a session's cases, and what they give here.
#[allow(dead_code, reason = "some tests use it")]
pub fn ours(s: &Session) -> (Vec<String>, Vec<String>) {
    let env = Env {
        style: &s.style,
        now: Some(NOW),
        ..Env::default()
    };
    let each = (s.cases.iter()).map(|e| (query(e), show(eval_row(e, &[], &env), &s.style)));
    each.unzip()
}

/// `e` with each literal moved to a column of three equal rows; those behind
/// the first of an operation on arrays stay if `keep`.
fn columns(e: &Expr, keep: bool, cols: &mut Vec<Column>) -> Expr {
    let mut sub = |x: &Expr| Box::new(columns(x, keep, cols));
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
        Expr::Array { op, args, ty } => {
            let each = args.iter().enumerate();
            let each = each.map(|(i, a)| match keep && i > 0 {
                true => a.clone().fold(&[]).unwrap_or_else(|_| a.clone()),
                false => *sub(a),
            });
            Expr::Array {
                op: op.clone(),
                args: each.collect(),
                ty: *ty,
            }
        }
        other => unreachable!("no case uses {other:?}"),
    }
}

/// The value of `e` from the batch kernels: its literals are columns of a
/// batch of three equal rows, so nothing is folded or constant.
fn batched(e: &Expr, keep: bool, env: &Env<'_>) -> Result<Datum> {
    let mut cols = Vec::new();
    let e = columns(e, keep, &mut cols);
    let b = Batch::new(cols, 3);
    Ok(match eval(&e, &b, Sel::All(3), env)? {
        Val::Col(c) => c.datum(2),
        Val::Const(d, _) => d,
    })
}

/// Postgres's answers to `queries`, in order, after the statements `set`.
pub fn answers(conn: &str, set: &str, queries: &[String]) -> Vec<String> {
    let mut script = format!("{RUNNER}{set}");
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
    compare(name, &[plain(cases)], |ours, theirs| ours == theirs);
}

/// [`check`] of cases under several settings.
#[allow(dead_code, reason = "some tests use it")]
pub fn check_in(name: &str, sessions: &[Session]) {
    compare(name, sessions, |ours, theirs| ours == theirs);
}

fn plain(cases: &[Expr]) -> Session {
    Session {
        set: String::new(),
        style: Style::default(),
        cases: cases.to_vec(),
    }
}

/// [`check`], where a number of more digits than `numeric` has here is
/// refused as out of range.
#[allow(dead_code, reason = "some tests use it")]
pub fn check_digits(name: &str, cases: &[Expr]) {
    compare(name, &[plain(cases)], same_digits);
}

fn same_digits(ours: &str, theirs: &str) -> bool {
    let digits = theirs.trim_start_matches(['-', '0', '.']);
    let long = digits.bytes().filter(u8::is_ascii_digit).count() > 38;
    ours == theirs || long && ours == "ERROR 22003 value overflows numeric format"
}

/// Whether two numbers of as many digits differ by one unit of the last.
fn one_apart(a: &str, b: &str) -> bool {
    let digits = |s: &str| s.replace('.', "").parse::<i128>();
    a.len() == b.len() && matches!((digits(a), digits(b)), (Ok(a), Ok(b)) if a.abs_diff(b) == 1)
}

/// [`check_digits`] of a server's answers now, of which one in 5,000 may
/// round the other way.
#[allow(dead_code, reason = "some tests use it")]
pub fn check_live(conn: &str, cases: &[Expr]) {
    live(conn, &[plain(cases)], same_digits);
}

/// [`check_near`] of a server's answers now.
#[allow(dead_code, reason = "some tests use it")]
pub fn check_live_near(conn: &str, cases: &[Expr]) {
    live(conn, &[plain(cases)], same_near);
}

/// [`check_in`] of a server's answers now.
#[allow(dead_code, reason = "some tests use it")]
pub fn check_live_in(conn: &str, sessions: &[Session]) {
    live(conn, sessions, |ours, theirs| ours == theirs);
}

fn live(conn: &str, sessions: &[Session], same: impl Fn(&str, &str) -> bool) {
    let (mut close, mut all, mut differ) = (0, 0, Vec::new());
    for s in sessions {
        let env = Env {
            now: Some(NOW),
            style: &s.style,
            ..Env::default()
        };
        let queries: Vec<String> = s.cases.iter().map(query).collect();
        all += queries.len();
        let theirs = answers(conn, &s.set, &queries);
        for ((e, q), theirs) in s.cases.iter().zip(&queries).zip(theirs) {
            let ours = show(eval_row(e, &[], &env), &s.style);
            if same(&ours, &theirs) {
                continue;
            }
            if one_apart(&ours, &theirs) {
                close += 1;
                continue;
            }
            differ.push(format!(
                "{}{q}\n  postgres: {theirs}\n  ours:     {ours}",
                s.set
            ));
        }
    }
    let n = differ.len();
    assert!(
        n == 0 && close * 5_000 <= all,
        "{n} of {all} differ, {close} by one unit:\n{}",
        differ.join("\n")
    );
}

/// [`check`], where the last bits of a float may differ: they are the C
/// library's, whose elementary functions change from version to version.
/// Numbers of too many digits are as in [`check_digits`].
#[allow(dead_code, reason = "each test uses one of the two")]
pub fn check_near(name: &str, cases: &[Expr]) {
    compare(name, &[plain(cases)], same_near);
}

/// [`check`] of sums of `real`s, which are rounded as they are added, in another order there.
#[allow(dead_code, reason = "some tests use it")]
pub fn check_sums(name: &str, cases: &[Expr]) {
    compare(name, &[plain(cases)], |ours, theirs| {
        let near = |a: f64, b: f64| (a - b).abs() <= a.abs() * 1e-5 + 1e-6;
        ours == theirs || matches!((ours.parse(), theirs.parse()), (Ok(a), Ok(b)) if near(a, b))
    });
}

fn same_near(ours: &str, theirs: &str) -> bool {
    let near = |a: f64, b: f64| (a - b).abs() <= a.abs() * 1e-15;
    let long = ours.len().max(theirs.len()) > 15;
    same_digits(ours, theirs)
        || matches!((ours.parse(), theirs.parse()), (Ok(a), Ok(b)) if long && near(a, b))
}

fn compare(name: &str, sessions: &[Session], same: impl Fn(&str, &str) -> bool) {
    let path = fixture(name);
    if recording() {
        let conn = pg::conninfo().expect("PSCALE_PG17 names a Postgres 17");
        let mut file = String::from("# Recorded from Postgres 17 (PSCALE_RECORD=1).\n");
        for s in sessions {
            if !s.set.is_empty() {
                let _ = writeln!(file, "!{}", s.set);
            }
            let queries: Vec<String> = s.cases.iter().map(query).collect();
            for (q, a) in queries.iter().zip(answers(&conn, &s.set, &queries)) {
                let _ = writeln!(file, "{}\t{}", esc(q), esc(&a));
            }
        }
        std::fs::write(&path, file).expect("fixture written");
    }
    let file = std::fs::read_to_string(&path).expect("record the fixture with PSCALE_RECORD=1");
    // A line `!` begins the answers under those settings.
    let mut set = "";
    let mut recorded: BTreeMap<String, String> = BTreeMap::new();
    for line in file.lines().filter(|l| !l.starts_with('#')) {
        if let Some(s) = line.strip_prefix('!') {
            set = s;
        } else if let Some((q, a)) = line.split_once('\t') {
            recorded.insert(format!("{set}{}", unesc(q)), unesc(a));
        }
    }
    let mut diffs = Vec::new();
    // As in a query, whose regular expressions are kept from row to row.
    let (budget, patterns) = (MemoryBudget::new(64 << 20), Patterns::new(None));
    let all = sessions
        .iter()
        .flat_map(|s| s.cases.iter().map(move |e| (s, e)));
    for (s, e) in all.clone() {
        let q = &format!("{}{}", s.set, query(e));
        let env = Env {
            style: &s.style,
            now: Some(NOW),
            budget: Some(&budget),
            patterns: Some(&patterns),
            ..Env::default()
        };
        let theirs = recorded
            .get(q)
            .unwrap_or_else(|| panic!("{q} is not recorded: run with PSCALE_RECORD=1"));
        let row = show(eval_row(e, &[], &env), &s.style);
        let mut batch = show(batched(e, false, &env), &s.style);
        if matches!(e, Expr::Array { .. }) && same(&batch, theirs) {
            batch = show(batched(e, true, &env), &s.style);
        }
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
        all.count(),
        diffs.join("\n")
    );
}

/// Checks answers to SQL that no [`Expr`] renders to, in order.
#[allow(dead_code, reason = "some tests use it")]
pub fn check_answers(name: &str, set: &str, queries: &[String], ours: &[String]) {
    let path = fixture(name);
    if recording() {
        let conn = pg::conninfo().expect("PSCALE_PG17 names a Postgres 17");
        let mut file = String::from("# Recorded from Postgres 17 (PSCALE_RECORD=1).\n");
        for (q, a) in queries.iter().zip(answers(&conn, set, queries)) {
            let _ = writeln!(file, "{}\t{}", esc(q), esc(&a));
        }
        std::fs::write(&path, file).expect("fixture written");
    }
    let file = std::fs::read_to_string(&path).expect("record the fixture with PSCALE_RECORD=1");
    let lines = file.lines().filter(|l| !l.starts_with('#'));
    let recorded: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once('\t'))
        .map(|(q, a)| (unesc(q), unesc(a)))
        .collect();
    let ours: Vec<(String, String)> = queries.iter().cloned().zip(ours.iter().cloned()).collect();
    assert_eq!(ours.len(), recorded.len(), "{name}: record it again");
    let differ: Vec<_> = ours.iter().zip(&recorded).filter(|(a, b)| a != b).collect();
    assert!(differ.is_empty(), "{} differ: {differ:#?}", differ.len());
}

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(format!("{name}.tsv"))
}

fn recording() -> bool {
    std::env::var("PSCALE_RECORD").is_ok_and(|v| v == "1")
}
