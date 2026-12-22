//! The recorded scalar oracle (AC-64, the scalar half): input conversions,
//! output formats, arithmetic and functions, each case one SQL expression
//! whose answer Postgres 17 gave is stored in `fixtures/scalar.tsv`. The
//! check runs without Postgres; `PSCALE_RECORD=1` with `PSCALE_PG17` set
//! records the file again.

mod common;

use std::collections::BTreeMap;
use std::fmt::Write as _;

use common::pg;
use pscale_exec::expr::{BinaryOp, Expr};
use pscale_exec::scalar::eval::{Env, eval_row};
use pscale_exec::scalar::ops;
use pscale_exec::testgen::sql;
use pscale_exec::types::{Datum, SqlType, TypeKind};

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/scalar.tsv");

fn text(s: &str) -> Expr {
    Expr::lit(Datum::Text(s.into()))
}

fn cast(e: Expr, to: SqlType) -> Expr {
    Expr::Cast {
        arg: Box::new(e),
        to,
    }
}

use pscale_exec::testgen::call as func;

/// Every case, in a fixed order.
fn cases() -> Vec<Expr> {
    let mut out = Vec::new();
    let ints = [
        "0",
        "-0",
        "+5",
        " 7 ",
        "12a",
        "",
        "-",
        "0x1F",
        "0X1f",
        "0o17",
        "0b101",
        "0x",
        "1_000",
        "1__0",
        "_1",
        "1_",
        "0x_1F",
        "32767",
        "32768",
        "-32768",
        "-32769",
        "2147483647",
        "2147483648",
        "-2147483648",
        "-2147483649",
        "9223372036854775807",
        "9223372036854775808",
        "-9223372036854775808",
        "79752.1",
        "1e3",
        " -12 ",
    ];
    for k in [SqlType::INT2, SqlType::INT4, SqlType::INT8] {
        for s in ints {
            out.push(cast(text(s), k));
        }
    }
    let floats = [
        "0",
        "-0",
        "1.5",
        "1e308",
        "1e309",
        "-1e309",
        "1e-320",
        "1e-400",
        "NaN",
        "nan",
        "Infinity",
        "-inf",
        "inf",
        "+Infinity",
        "1.7976931348623157e308",
        "0.1",
        "123456789012345678",
        "1e15",
        "1e14",
        "1e-4",
        "1e-5",
        " 3.25 ",
        "abc",
        "1.0.0",
        ".5",
        "5.",
        "-.5e-3",
        "100",
        "123456789012345",
        "1234567890123456",
        "0.000123",
        "2.5e-7",
        "68719476735.9921875",
        "0x10",
        "-0x1.8p1",
        "0x.8",
        "0x1p-1074",
        "0x1p-1080",
        "0x1p1024",
        "0xg",
        "0x",
        "+0XAp-2",
        "0x1.00000000000008000001p0",
        "0x1000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000p-396",
        "0x1p99999999999",
        "0x1p-99999999999",
        "0x0.0000000000000000000001p88",
    ];
    for s in floats {
        out.push(cast(text(s), SqlType::FLOAT8));
    }
    let numerics = [
        "0",
        "-0",
        "0.000",
        "1.50",
        "-1.5e3",
        "1e-3",
        ".5",
        "5.",
        "NaN",
        "nan",
        "Infinity",
        "-Infinity",
        "inf",
        "abc",
        "1e",
        "12345678901234567890123456789.123456789",
        " 12.30 ",
        "-0.00100",
        "99999999999999999999999999999999999999",
        "1e37",
        "-7.5E+2",
        "1_000.5",
        "1__2",
        "_1",
        "1_",
        "1._5",
        "0e-16383",
        "0e-16384",
        "0e-65535",
        "1e-20",
        "1_0e1_0",
        "1e1__0",
        "0e100000",
        "1e-100000",
    ];
    for s in numerics {
        out.push(cast(text(s), SqlType::NUMERIC));
    }
    let nvals = [
        "0",
        "1",
        "-1",
        "3",
        "7",
        "0.1",
        "2.50",
        "-12.345",
        "1e10",
        "123456789.123456789",
        "NaN",
        "Infinity",
        "-Infinity",
    ];
    let num = |s: &str| cast(text(s), SqlType::NUMERIC);
    for a in nvals {
        for b in nvals {
            for op in [
                BinaryOp::Add,
                BinaryOp::Sub,
                BinaryOp::Mul,
                BinaryOp::Div,
                BinaryOp::Mod,
            ] {
                out.push(num(a).binary(op, num(b)));
            }
        }
    }
    // Quotients whose dividend, scaled to the result, passes 38 digits
    // while the quotient fits (regression file numeric.sql found these).
    for (a, b) in [
        ("1", "99999999999999999999999999999999999999"),
        (
            "12345678901234567890123456789012345678",
            "98765432109876543210987654321098765432",
        ),
        ("-1e37", "3e37"),
        (
            "-99999999999999999999999999999999999999",
            "99999999999999999999999999999999999998",
        ),
        ("0.00000000000000000000000000000000000001", "7"),
    ] {
        out.push(num(a).binary(BinaryOp::Div, num(b)));
    }
    for (p, s) in [(5, 2), (3, 0), (10, 4), (2, 1)] {
        for v in [
            "1.005", "-1.005", "999.995", "123.4", "0.05", "NaN", "Infinity", "12345", "-0.004",
        ] {
            out.push(cast(num(v), SqlType::numeric(p, s)));
        }
    }
    for k in [SqlType::INT2, SqlType::INT4, SqlType::INT8, SqlType::FLOAT8] {
        for v in [
            "0.5", "1.5", "2.5", "-0.5", "-2.5", "32767.4", "32767.5", "NaN", "Infinity", "1e20",
            "-123.456",
        ] {
            out.push(cast(num(v), k));
        }
    }
    let f = |s: &str| cast(text(s), SqlType::FLOAT8);
    for v in [
        "0.1", "1e30", "1e-308", "NaN", "Infinity", "-0", "123.456", "1e15", "1e16", "2.5", "1e-5",
    ] {
        out.push(cast(f(v), SqlType::NUMERIC));
    }
    for k in [SqlType::INT2, SqlType::INT4, SqlType::INT8] {
        for v in [
            "0.5",
            "1.5",
            "2.5",
            "-2.5",
            "32767.5",
            "-32768.5",
            "2147483647.5",
            "NaN",
            "Infinity",
            "9.2233720368547758e18",
        ] {
            out.push(cast(f(v), k));
        }
    }
    let dates = [
        "2024-02-29",
        "2023-02-29",
        "2024-13-01",
        "0001-01-01",
        "infinity",
        "-infinity",
        "2024-1-5",
        "2024-01-05 10:00",
        "garbage",
        "1999-12-31",
        "2000-01-01",
        "1970-01-01",
        "9999-12-31",
        "01-02-03",
        "1-02-03",
        "024-01-05",
        "99-01-01",
    ];
    for s in dates {
        out.push(cast(text(s), SqlType::DATE));
        out.push(cast(cast(text(s), SqlType::DATE), SqlType::TIMESTAMP));
    }
    let stamps = [
        "2024-01-05 10:20:30",
        "2024-01-05T10:20:30.123456",
        "2024-01-05 10:20:30.5",
        "2024-01-05",
        "2024-01-05 24:00:00",
        "2024-01-05 25:00",
        "infinity",
        "-infinity",
        "1970-01-01 00:00:00",
        "1969-12-31 23:59:59.999999",
        "2024-01-05 10:61",
    ];
    for s in stamps {
        out.push(cast(text(s), SqlType::TIMESTAMP));
        out.push(cast(cast(text(s), SqlType::TIMESTAMP), SqlType::DATE));
    }
    let bools = [
        "t", "true", "TRUE", "yes", "y", "on", "1", "f", "false", "no", "n", "off", "0", "o", "of",
        "tru", "2", "", " t ",
    ];
    for s in bools {
        out.push(cast(text(s), SqlType::BOOL));
    }
    for v in [
        "-1.5",
        "2.5",
        "0.5",
        "-0.5",
        "-1",
        "4",
        "NaN",
        "Infinity",
        "-Infinity",
        "1e300",
        "-0",
    ] {
        for g in ["floor", "ceil", "round", "sqrt", "abs"] {
            out.push(func(g, &[TypeKind::Float8], vec![f(v)]));
        }
    }
    for (s, k) in [
        ("-32768", SqlType::INT2),
        ("-2147483648", SqlType::INT4),
        ("-9223372036854775808", SqlType::INT8),
        ("-5", SqlType::INT4),
    ] {
        out.push(func("abs", &[k.kind], vec![cast(text(s), k)]));
        out.push(Expr::Unary {
            op: pscale_exec::expr::UnaryOp::Neg,
            arg: Box::new(cast(text(s), k)),
        });
    }
    for s in ["Abc", "ÉÀé", "", "straße", "ǅ"] {
        for g in ["lower", "upper", "char_length", "octet_length"] {
            out.push(func(g, &[TypeKind::Text], vec![text(s)]));
        }
        for (start, count) in [
            (1, None),
            (2, Some(2)),
            (0, Some(2)),
            (-1, Some(3)),
            (3, Some(-1)),
            (10, Some(1)),
        ] {
            let int = |v: i32| Expr::lit(Datum::Int4(v));
            let mut args = vec![text(s), int(start)];
            if let Some(c) = count {
                args.push(int(c));
            }
            let kinds = [TypeKind::Text, TypeKind::Int4, TypeKind::Int4];
            out.push(func("substr", &kinds[..args.len()], args));
        }
    }
    for (a, op, b) in [
        ("1e308", BinaryOp::Mul, "10"),
        ("1e-308", BinaryOp::Mul, "1e-308"),
        ("1", BinaryOp::Div, "0"),
        ("0", BinaryOp::Div, "0"),
        ("NaN", BinaryOp::Div, "0"),
        ("Infinity", BinaryOp::Sub, "Infinity"),
        ("1e308", BinaryOp::Add, "1e308"),
        ("1e-300", BinaryOp::Div, "1e300"),
        ("Infinity", BinaryOp::Mul, "0"),
        ("-0", BinaryOp::Add, "0"),
    ] {
        out.push(f(a).binary(op, f(b)));
    }
    out.push(num("1e-10000").binary(BinaryOp::Mul, num("1e-10000")));
    out.push(num("1.5e-8192").binary(BinaryOp::Mul, num("1e-8192")));
    out.push(num("-2.5e-8192").binary(BinaryOp::Mul, num("1e-8192")));
    for (k, a, op, b) in [
        (SqlType::INT2, "32767", BinaryOp::Add, "1"),
        (SqlType::INT2, "-32768", BinaryOp::Div, "-1"),
        (SqlType::INT4, "-2147483648", BinaryOp::Div, "-1"),
        (SqlType::INT4, "-2147483648", BinaryOp::Mod, "-1"),
        (SqlType::INT8, "-9223372036854775808", BinaryOp::Mod, "-1"),
        (SqlType::INT8, "9223372036854775807", BinaryOp::Mul, "2"),
        (SqlType::INT4, "7", BinaryOp::Mod, "0"),
        (SqlType::INT4, "-7", BinaryOp::Mod, "3"),
        (SqlType::INT4, "-7", BinaryOp::Div, "2"),
    ] {
        out.push(cast(text(a), k).binary(op, cast(text(b), k)));
    }
    out
}

/// Escapes a tab-separated field.
fn esc(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('\t', "\\t")
        .replace('\n', "\\n")
}

fn unesc(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('t') => out.push('\t'),
                Some('n') => out.push('\n'),
                Some(o) => out.push(o),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn query(e: &Expr) -> String {
    format!("SELECT CAST({} AS text)", sql::expr(e, &[], &[]))
}

/// The executor's answer: the folded expression evaluated, as text.
fn ours(e: &Expr) -> String {
    let r = e
        .lower_in_lists()
        .fold(&[])
        .and_then(|f| eval_row(&f, &[], &Env::default()));
    match r {
        Err(err) => format!("ERROR {}", err.state.code()),
        Ok(Datum::Null) => "\\N".into(),
        Ok(d) => {
            let mut s = String::new();
            ops::to_text(&d, Default::default(), &mut s);
            s
        }
    }
}

fn record(conn: &str) {
    let cases = cases();
    let mut script = String::from(pg::RUNNER);
    for (i, e) in cases.iter().enumerate() {
        let _ = writeln!(
            script,
            "SELECT '#{i}';\nSELECT * FROM pg_temp.run({});",
            pg::quote(&query(e))
        );
    }
    let out = pg::run(conn, &script);
    let mut answers: Vec<String> = Vec::new();
    for line in out.lines() {
        if line.starts_with('#') {
            answers.push(String::new());
        } else if let Some(a) = answers.last_mut() {
            a.push_str(line);
        }
    }
    assert_eq!(answers.len(), cases.len());
    let mut file = String::from(
        "# Recorded from Postgres 17 by crates/exec/tests/scalar_oracle.rs (PSCALE_RECORD=1).\n",
    );
    for (e, a) in cases.iter().zip(answers) {
        let _ = writeln!(file, "{}\t{}", esc(&query(e)), esc(&a));
    }
    std::fs::write(FIXTURE, file).expect("fixture written");
}

#[test]
fn scalars_match_recorded_postgres() {
    if std::env::var("PSCALE_RECORD").is_ok_and(|v| v == "1") {
        record(&pg::conninfo().expect("PSCALE_PG17 names a Postgres 17"));
    }
    let file = std::fs::read_to_string(FIXTURE)
        .expect("fixtures/scalar.tsv: record it with PSCALE_RECORD=1");
    let recorded: BTreeMap<String, String> = file
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split_once('\t'))
        .map(|(q, a)| (unesc(q), unesc(a)))
        .collect();
    let mut diffs = Vec::new();
    let cases = cases();
    for e in &cases {
        let q = query(e);
        let Some(theirs) = recorded.get(&q) else {
            panic!("{q} is not recorded: run with PSCALE_RECORD=1");
        };
        let mine = ours(e);
        if &mine != theirs {
            diffs.push(format!("{q}\n  postgres: {theirs}\n  pscale:   {mine}"));
        }
    }
    assert!(
        diffs.is_empty(),
        "{} of {} differ:\n{}",
        diffs.len(),
        cases.len(),
        diffs.join("\n")
    );
    assert!(cases.len() >= 1_000, "{} cases", cases.len());
    // The one recorded limit (OQ-53): numeric is an i128, so 1e308 as
    // numeric, 309 digits in Postgres, overflows here.
    let wide = cast(cast(text("1e308"), SqlType::FLOAT8), SqlType::NUMERIC);
    assert_eq!(ours(&wide), "ERROR 22003");
}
