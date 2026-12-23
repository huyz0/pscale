//! The functions of regular expressions, and the patterns of `SIMILAR TO`
//! and `LIKE .. ESCAPE`, against recorded answers of Postgres 17. What a
//! pattern matches is the business of `pscale-regex`; here it is what the
//! functions make of its matches.

mod common;

use common::recorded;
use pscale_exec::arrays::{ArrayFunc, ArrayOp};
use pscale_exec::error::Result;
use pscale_exec::expr::{Expr, Func};
use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::run_query;
use pscale_exec::plan::{PhysicalPlan, Query, SetCall};
use pscale_exec::scalar::eval::{Env, eval_row};
use pscale_exec::sets::SetFunc;
use pscale_exec::testgen::source::MemSource;
use pscale_exec::testgen::{Rng, sql};
use pscale_exec::types::{Datum, Field, SqlType, TypeKind};

const TEXTS: [&str; 16] = [
    "",
    "a",
    "abc",
    "foobarbequebaz",
    "aaa",
    "ab ab  ab",
    "the quick brown fox",
    "éaéüb日本語",
    "日本",
    "A1b22C333",
    "x=1;y=22;;z=",
    "line one\nline two\n",
    "a.b\\c\"d",
    "abcabcabc",
    "%_[]()",
    "  ",
];

const PATTERNS: [&str; 40] = [
    "",
    "a",
    "b*",
    "a*",
    "(a)(b)?(c)?",
    "(bar)(beque)",
    "(foo|(bar))(b)",
    "[0-9]+",
    "([a-z]+)=([0-9]*)",
    "\\s+",
    "\\s*",
    "\\y",
    "^",
    "$",
    "^line",
    "e$",
    ".",
    "(.)\\1",
    "(.)(.)(.)(.)(.)(.)(.)(.)(.)(.)",
    "x*?",
    "(a|ab)(c|bcd)?",
    "(?=b)",
    "(?i)ABC",
    "***=a.b",
    "é|日",
    "[^a-z]",
    "\\w+ # a word",
    "a.b",
    "[[:alpha:]]+",
    "(",
    "a**",
    "[z-a]",
    "[[:nope:]]",
    "\\",
    "a{2,1}",
    ";",
    "(z)|(a)",
    "()",
    "ab(?:c)",
    "one.line",
];

const TO: [&str; 14] = [
    "", "X", "[\\&]", "<\\1>", "\\2\\1", "\\0", "\\\\", "\\", "a\\", "\\9", "\\\\1", "é\\&日",
    "\\x\\1\\", "$1&",
];

const OPTIONS: [&str; 20] = [
    "", "g", "i", "gi", "ig", "n", "m", "p", "w", "s", "x", "gx", "b", "e", "q", "gq", "c", "ic",
    "z", "gé",
];

const NUMBERS: [&str; 10] = ["1", "2", "3", "0", "-1", "4", "9", "15", "1", "2147483647"];

fn typed(v: &str, kind: TypeKind) -> Expr {
    Expr::lit(Datum::Text(v.into())).cast(SqlType::of(kind))
}

fn pick<'a>(rng: &mut Rng, from: &[&'a str]) -> &'a str {
    from[rng.below(from.len() as u64) as usize]
}

/// Values for the arguments `kinds` of a function: a text, a pattern, what
/// it is replaced by, then numbers and options.
fn arguments(rng: &mut Rng, kinds: &[TypeKind], replaces: bool) -> Vec<Expr> {
    let each = kinds.iter().enumerate().map(|(i, kind)| {
        if rng.below(60) == 0 {
            return Expr::null(SqlType::of(*kind));
        }
        let from: &[&str] = match (i, kind) {
            (0, _) => &TEXTS,
            (1, _) => &PATTERNS,
            (2, _) if replaces => &TO,
            (_, TypeKind::Int4) => &NUMBERS,
            _ => &OPTIONS,
        };
        typed(pick(rng, from), *kind)
    });
    each.collect()
}

#[test]
fn functions_do_with_matches_what_was_recorded() {
    let mut rng = Rng::new(108);
    let mut cases = Vec::new();
    let named = |f: &Func| f.name().contains("regex") || f.oid() == 2073;
    let mut funcs = 0;
    for func in Func::all().filter(named) {
        funcs += 1;
        for _ in 0..100 {
            let args = arguments(&mut rng, func.args(), func.name() == "regexp_replace");
            cases.push(Expr::Func { func, args });
        }
    }
    assert_eq!(funcs, 30);
    for oid in [2767, 2768, 3396, 3397] {
        let func = ArrayFunc::by_oid(oid).expect("in the table");
        let kinds = func.args(TypeKind::Text).expect("a kind each");
        for _ in 0..150 {
            cases.push(Expr::Array {
                op: ArrayOp::Call(func),
                args: arguments(&mut rng, &kinds, false),
                ty: SqlType::of(TypeKind::Text.array().expect("an array")),
            });
        }
    }
    // Groups and later matches that there are, which few of the numbers above ask for.
    let near = |rng: &mut Rng, kinds: &[TypeKind]| -> Vec<Expr> {
        let each = kinds.iter().enumerate().map(|(i, kind)| {
            let from: &[&str] = match (i, kind) {
                (0, _) => &["foobarbequebaz", "abcabcabc", "x=1;y=22;;z=", "a b\nA B"],
                (1, _) => &[
                    "(a|b)(.)?",
                    "([a-z])",
                    "(b)(a)?",
                    "(.)(\\w)",
                    "a b # it",
                    "(?:b)",
                ],
                (4, TypeKind::Int4) if kinds.len() == 7 => &["0", "1"],
                (_, TypeKind::Int4) => &["1", "2", "1", "3"],
                _ => &["", "i", "x", "xt", "xtn"],
            };
            typed(pick(rng, from), *kind)
        });
        each.collect()
    };
    for func in Func::all().filter(|f| named(f) && f.name() != "regexp_replace") {
        for _ in 0..40 {
            let args = near(&mut rng, func.args());
            cases.push(Expr::Func { func, args });
        }
    }
    // Groups after the first in what a match is replaced by.
    let replace = Func::by_oid(2285).expect("in the table");
    for to in [r"\2", r"\2-\1", r"\1\3", r"\3", r"\4", r"<\2\&>"] {
        for (text, pattern) in [("abcabd", "(a)(b)(c)?"), ("x=1;y=22", r"(\w)=(\d+)")] {
            let args = [text, pattern, to, "g"].map(|v| typed(v, TypeKind::Text));
            let args = args.to_vec();
            cases.push(Expr::Func {
                func: replace,
                args,
            });
        }
    }
    recorded::check("regex", &cases);
}

#[test]
fn functions_that_return_a_set_give_the_recorded_rows() {
    let mut rng = Rng::new(2763);
    let (mut queries, mut ours) = (Vec::new(), Vec::new());
    for (oid, n) in [(2763, 2), (2764, 3), (2765, 2), (2766, 3)] {
        let func = SetFunc::by_oid(oid).expect("in the table");
        let ty = match func {
            SetFunc::Matches => TypeKind::Text.array().expect("an array"),
            _ => TypeKind::Text,
        };
        for _ in 0..200 {
            let args = arguments(&mut rng, &[TypeKind::Text; 3][..n], false);
            let shown: Vec<String> = args.iter().map(|a| sql::expr(a, &[], &[])).collect();
            queries.push(format!(
                "SELECT string_agg(r::text, E'\\n' ORDER BY n) FROM {}({}) WITH ORDINALITY f(r, n)",
                if ty == TypeKind::Text {
                    "regexp_split_to_table"
                } else {
                    "regexp_matches"
                },
                shown.join(", ")
            ));
            ours.push(match rows(func, &args, SqlType::of(ty)) {
                Ok(rows) if rows.is_empty() => r"\N".into(),
                Ok(rows) => rows.join("\n"),
                Err(e) => format!("ERROR {} {}", e.state.code(), e.message),
            });
        }
    }
    recorded::check_answers("regex_sets", "", &queries, &ours);
}

/// The rows of a call, as text.
fn rows(func: SetFunc, args: &[Expr], ty: SqlType) -> Result<Vec<String>> {
    let plan = PhysicalPlan::Expand {
        input: Box::new(PhysicalPlan::Values {
            schema: Vec::new(),
            rows: vec![Vec::new()],
        }),
        carry: Vec::new(),
        sets: vec![SetCall {
            func,
            args: args.to_vec(),
            cols: vec![Field::new("r", ty, true)],
        }],
        ordinality: None,
        outer: false,
        on: None,
    };
    let env = Env::default();
    let query = Query {
        init: Vec::new(),
        root: plan,
    };
    let budget = MemoryBudget::new(64 << 20);
    let rows = run_query(&query, &budget, env, &MemSource::default())?;
    rows.iter()
        .map(|r| {
            let shown = Expr::lit(r[0].clone()).cast(SqlType::TEXT);
            match eval_row(&shown, &[], &Env::default())? {
                Datum::Text(t) => Ok(t.into()),
                other => panic!("{other:?} is no text"),
            }
        })
        .collect()
}

/// Parts of patterns, special to one or another.
const PARTS: [&str; 22] = [
    "a",
    "é",
    "%",
    "_",
    "[",
    "]",
    "^",
    "(",
    ")",
    "|",
    "*",
    ".",
    "$",
    "\\",
    "\"",
    "#",
    "#\"",
    "\\\"",
    "日",
    "[^]",
    "{2}",
    "[[:alpha:]]",
];

#[test]
fn escapes_are_rewritten_as_recorded() {
    let mut rng = Rng::new(1986);
    let mut cases = Vec::new();
    for oid in [1623, 1637, 1986, 1987] {
        let func = Func::by_oid(oid).expect("in the table");
        for _ in 0..250 {
            let len = rng.below(9);
            let p: String = (0..len).map(|_| pick(&mut rng, &PARTS)).collect();
            let escape = pick(&mut rng, &["#", "#", "\\", "", "é", "日", "[", "ab", "éa"]);
            let mut args = vec![typed(&p, TypeKind::Text), typed(escape, TypeKind::Text)];
            for a in &mut args {
                if rng.below(40) == 0 {
                    *a = Expr::null(SqlType::TEXT);
                }
            }
            args.truncate(func.args().len());
            cases.push(Expr::Func { func, args });
        }
    }
    // Characters of several bytes escaped inside brackets, where they say what a `]` is.
    let similar = Func::by_oid(1986).expect("in the table");
    for p in [
        "[\u{e9}]%]_",
        "[\u{65e5}]%]_",
        "[\u{e9}\u{65e5}]%]_",
        "[#]%]_",
        "[#\u{65e5}]%]_",
        "[^\u{65e5}]%]_",
        "[^\u{e9}\u{65e5}]%]_",
        "[^#\u{e9}]%]_",
        "[\u{e9}a]%]_",
        "[\u{65e5}^]%]_",
        "[a]%]_",
    ] {
        for escape in ["#", "\u{e9}", "\u{65e5}"] {
            let args = vec![typed(p, TypeKind::Text), typed(escape, TypeKind::Text)];
            cases.push(Expr::Func {
                func: similar,
                args,
            });
        }
    }
    recorded::check("regex_escapes", &cases);
}
