//! Postgres 17's own regression tests for what the executor ports: the
//! integer, float, numeric, boolean, date and string types and their
//! operators (`src/test/regress/{sql,expected}`, copied unchanged into
//! `pg17/`). Each statement the harness can plan runs on the executor
//! (`VALUES`, or a table scan with filter, sort, projection and limit),
//! and its rows or its error message must equal Postgres's expected
//! output. A statement outside the harness's SQL subset, under a session
//! setting it does not model, or refused by the executor with `0A000`
//! where Postgres succeeds, is not ported; `floors.tsv` holds the count
//! ported per file, which may only rise, and `known.tsv` lists each
//! accepted difference with its reason.

mod copy;
mod db;
mod funcs;
mod group;
mod lex;
mod plan;
mod query;
mod script;
mod sql;
mod stmt;

use std::collections::BTreeMap;

use db::Db;
use plan::Stop;
use script::{Expected, cell, expected, pair, split};
use sql::Stmt;
use stmt::parse;

const FILES: [(&str, &str, &str); 11] = [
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
    (
        "timestamp",
        include_str!("pg17/timestamp.sql"),
        include_str!("pg17/timestamp.out"),
    ),
    (
        "varchar",
        include_str!("pg17/varchar.sql"),
        include_str!("pg17/varchar.out"),
    ),
    (
        "aggregates",
        include_str!("pg17/aggregates.sql"),
        include_str!("pg17/aggregates.out"),
    ),
];

fn setup() -> Db {
    let mut db = Db::new();
    for s in split(include_str!("pg17/test_setup.sql")) {
        if let Some(file) = copy::set_filename(&s) {
            db.filename = Some(file);
            continue;
        }
        let parsed = copy::parse(&s, db.filename.as_deref()).unwrap_or_else(|| parse(&s));
        if let Ok(stmt) = parsed {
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

/// Digits the widest number in `s` needs: its significant digits, plus
/// the zeros an exponent (`4.4e131071`, `1e-16383`) puts beside them.
fn longest_number(s: &str) -> usize {
    let b = s.as_bytes();
    let mut widest = 0;
    let mut i = 0;
    while i < b.len() {
        let starts = (b[i].is_ascii_digit() || b[i] == b'.')
            && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_'));
        if !starts {
            i += 1;
            continue;
        }
        let at = i;
        while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'.' || b[i] == b'_') {
            i += 1;
        }
        let digits = s[at..i]
            .chars()
            .filter(char::is_ascii_digit)
            .skip_while(|&c| c == '0')
            .count();
        let mut exp = 0usize;
        if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
            let mut j = i + 1;
            if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
                j += 1;
            }
            let from = j;
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            if j > from {
                exp = s[from..j].parse().unwrap_or(usize::MAX / 2);
                i = j;
            }
        }
        widest = widest.max(digits.saturating_add(exp));
    }
    widest
}

/// Whether a statement is past the executor's 38-digit numeric: Postgres
/// succeeded on a number longer than that, in the statement or its result.
fn past_38_digits(text: &str, want: &Expected) -> bool {
    let rows = match want {
        Expected::Rows(r) => r
            .iter()
            .flatten()
            .map(|c| longest_number(c))
            .max()
            .unwrap_or(0),
        Expected::Nothing => 0,
        Expected::Error(_) => return false,
    };
    rows.max(longest_number(text)) > 38
}

/// One statement's outcome.
enum Outcome {
    NotPorted(String),
    Compared(Expected),
}

fn run_one(db: &mut Db, text: &str, want: &Expected) -> Outcome {
    if let Some(why) = db.session_differs() {
        return Outcome::NotPorted(why);
    }
    if db.reads_tainted(text) {
        return Outcome::NotPorted("reads a table an unported statement changed".into());
    }
    let parsed = copy::parse(text, db.filename.as_deref()).unwrap_or_else(|| parse(text));
    let stmt = match parsed {
        Ok(s) => s,
        Err(why) => return Outcome::NotPorted(why),
    };
    // Groups come out in an order neither side promises (Postgres's
    // depends on its plan): compare them as multisets.
    let unordered =
        matches!(&stmt, Stmt::Select(s) if !s.group_by.is_empty() && s.order.is_empty());
    match db.run(&stmt) {
        Ok(mut got) => {
            let Expected::Rows(rows) = want else {
                return Outcome::Compared(got.result);
            };
            let Expected::Rows(got_rows) = &mut got.result else {
                return Outcome::Compared(got.result);
            };
            if unordered {
                got_rows.sort();
            }
            // Read Postgres's cells with the alignment of our columns.
            let want_rows = rows
                .iter()
                .map(|r| {
                    r.iter()
                        .enumerate()
                        .map(|(i, c)| cell(c, got.right_aligned.get(i).copied().unwrap_or(true)))
                        .collect()
                })
                .collect::<Vec<Vec<String>>>();
            let mut want_rows = want_rows;
            if unordered {
                want_rows.sort();
            }
            if got.result == Expected::Rows(want_rows) {
                return Outcome::Compared(want.clone());
            }
            Outcome::Compared(got.result)
        }
        Err(Stop::Unsupported(why)) => Outcome::NotPorted(why),
        // Postgres raises 0A000 too (`cannot convert NaN to smallint`):
        // compare when it failed, else the executor does not run this yet.
        Err(Stop::Refused(m)) if matches!(want, Expected::Error(_)) => {
            Outcome::Compared(Expected::Error(m))
        }
        Err(Stop::Refused(m)) => Outcome::NotPorted(format!("executor refuses: {m}")),
        Err(Stop::Error(m)) => Outcome::Compared(Expected::Error(m)),
    }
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
        for (k, (text, chunk)) in pair(script, out).into_iter().enumerate() {
            if let Some(v) = text.trim().strip_prefix("\\pset null ") {
                db.null = v.trim().trim_matches('\'').replace("\\\\", "\\");
                continue;
            }
            if db.setting(&text) {
                continue;
            }
            if let Some(file) = copy::set_filename(&text) {
                db.filename = Some(file);
                continue;
            }
            let Some(chunk) = chunk else {
                *skipped
                    .entry("statement not found in the expected output".into())
                    .or_default() += 1;
                db.skipped(&text);
                continue;
            };
            let want = expected(chunk);
            let got = match run_one(&mut db, &text, &want) {
                Outcome::NotPorted(why) => {
                    *skipped.entry(why.chars().take(48).collect()).or_default() += 1;
                    db.skipped(&text);
                    continue;
                }
                Outcome::Compared(got) => got,
            };
            // Past 38 digits the executor fails with 22003 where Postgres
            // succeeds: the documented numeric limit (OQ-53).
            if got == Expected::Error("value overflows numeric format".into())
                && past_38_digits(&text, &want)
            {
                *skipped.entry("numeric past 38 digits".into()).or_default() += 1;
                db.skipped(&text);
                continue;
            }
            ported += 1;
            let id = format!("{name}:{k}");
            match (got == want, known.contains_key(&id)) {
                (true, true) => failures.push(format!("{id}: listed in known.tsv but now matches")),
                (false, true) => {
                    seen_known.push(id);
                    // An accepted difference in a write leaves its table
                    // unlike Postgres's.
                    db.skipped(&text);
                }
                (false, false) => failures.push(format!(
                    "{id}: {}\n  postgres: {want:?}\n  pscale:   {got:?}",
                    text.lines().next().unwrap_or("")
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
