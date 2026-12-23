//! What `jsonpath`s find in documents, against recorded answers of
//! Postgres 17 (AC-201).

mod common;
#[path = "common/path_cases.rs"]
mod path_cases;

use common::jsons::{GOT, got, quote};
use common::{pg, recorded};
use path_cases::{CHOSEN, VARS};
use pscale_exec::batch::{Batch, Column, Sel};
use pscale_exec::eval::{Val, eval};
use pscale_exec::expr::{Expr, Func};
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::ops::cast;
use pscale_exec::testgen::Rng;
use pscale_exec::types::{Datum, SqlType};

/// A document of few keys and values, so that paths find some.
fn document(rng: &mut Rng, levels: u32) -> String {
    let leaf = [
        "1", "2", "-3", "0", "1.50", "10", "\"a\"", "\"ab\"", "\"1\"", "\"\"", "null", "true",
        "false", "[]", "{}", "1e2", "\"B\"",
    ];
    if levels == 0 || rng.below(4) == 0 {
        return rng.pick(&leaf).into();
    }
    let n = rng.below(4);
    if rng.below(2) == 0 {
        let all: Vec<String> = (0..n).map(|_| document(rng, levels - 1)).collect();
        return format!("[{}]", all.join(", "));
    }
    let all: Vec<String> = ["a", "b", "c"][..n as usize]
        .iter()
        .map(|k| format!("\"{k}\": {}", document(rng, levels - 1)))
        .collect();
    format!("{{{}}}", all.join(", "))
}

/// An expression over it: `at` is `$`, or `@` in a filter, and whether it is
/// in a subscript, where there is a `last`.
fn expr(rng: &mut Rng, at: (&str, bool), levels: u32) -> String {
    let mut e: String = match rng.below(if levels == 0 { 7 } else { 11 }) {
        0..3 => at.0.into(),
        3 => if at.1 { "last" } else { at.0 }.into(),
        4 => rng.pick(&["$", "$x", "$y", "$z", "$o", "$n"]).into(),
        5 => rng.pick(&["1", "2", "0", "1.5", "-3", "10"]).into(),
        6 => rng.pick(&["\"a\"", "\"1\"", "null", "true", "$"]).into(),
        7 => {
            let sign = rng.pick(&["+", "-", "*", "/", "%"]);
            let (a, b) = (expr(rng, at, levels - 1), expr(rng, at, levels - 1));
            format!("({a} {sign} {b})")
        }
        8 => format!("({}{})", rng.pick(&["-", "+"]), expr(rng, at, levels - 1)),
        9 => format!("({})", predicate(rng, at, levels - 1)),
        _ => at.0.into(),
    };
    if e.starts_with(|c: char| c.is_ascii_digit() || c == '-') {
        e = format!("({e})");
    }
    for _ in 0..rng.below(4) {
        e.push_str(&match rng.below(if levels == 0 { 10 } else { 14 }) {
            0..4 => rng.pick(&[".a", ".b", ".c"]).into(),
            4 | 5 => "[*]".into(),
            6 => rng
                .pick(&["[0]", "[1]", "[last]", "[0 to 1]", "[1, 0]", "[last - 1]"])
                .into(),
            7 => rng
                .pick(&[
                    ".*",
                    ".**",
                    ".**{1}",
                    ".**{0 to 1}",
                    ".**{last}",
                    ".**{1 to last}",
                ])
                .into(),
            8 | 9 => rng
                .pick(&[
                    ".type()",
                    ".size()",
                    ".abs()",
                    ".floor()",
                    ".ceiling()",
                    ".double()",
                    ".integer()",
                    ".bigint()",
                    ".number()",
                    ".decimal()",
                    ".decimal(3,1)",
                    ".string()",
                    ".boolean()",
                    ".keyvalue().key",
                    ".keyvalue().value",
                ])
                .into(),
            10 => format!("[{}]", expr(rng, (at.0, true), levels - 1)),
            _ => format!(" ? ({})", predicate(rng, ("@", at.1), levels - 1)),
        });
    }
    e
}

fn predicate(rng: &mut Rng, at: (&str, bool), levels: u32) -> String {
    let inner = levels.saturating_sub(1);
    match rng.below(if levels == 0 { 6 } else { 11 }) {
        0..4 => {
            let sign = rng.pick(&["==", "!=", "<", ">", "<=", ">="]);
            format!("{} {sign} {}", expr(rng, at, inner), expr(rng, at, inner))
        }
        4 => {
            let what = [
                "starts with \"a\"",
                "starts with $y",
                "like_regex \"^a\"",
                "like_regex \"b$\" flag \"i\"",
            ];
            format!("{} {}", expr(rng, at, inner), rng.pick(&what))
        }
        5 => format!("exists ({})", expr(rng, at, inner)),
        6 | 7 => {
            let sign = rng.pick(&["&&", "||"]);
            let (a, b) = (predicate(rng, at, inner), predicate(rng, at, inner));
            format!("({a}) {sign} ({b})")
        }
        8 => format!("!({})", predicate(rng, at, inner)),
        9 => format!("({}) is unknown", predicate(rng, at, inner)),
        _ => format!("({})", predicate(rng, at, inner)),
    }
}

/// Every function, whether it hides errors, and whether it is an operator's.
const FUNCS: [(u32, &str, Option<bool>); 10] = [
    (4007, "jsonb_path_query_array", Some(false)),
    (4007, "jsonb_path_query_array", Some(true)),
    (4008, "jsonb_path_query_first", Some(false)),
    (4008, "jsonb_path_query_first", Some(true)),
    (4005, "jsonb_path_exists", Some(false)),
    (4005, "jsonb_path_exists", Some(true)),
    (4009, "jsonb_path_match", Some(false)),
    (4009, "jsonb_path_match", Some(true)),
    (4010, "jsonb_path_exists_opr", None),
    (4011, "jsonb_path_match_opr", None),
];

struct Asked {
    doc: Datum,
    path: Datum,
    vars: Datum,
    sql: String,
}

impl Asked {
    fn new(doc: &str, path: &str) -> Option<Asked> {
        let read = |s: &str, ty| cast(&Datum::Text(s.into()), ty, &Env::default());
        Some(Asked {
            doc: read(doc, SqlType::JSONB).expect("a document"),
            path: read(path, SqlType::JSONPATH).ok()?,
            vars: read(VARS, SqlType::JSONB).expect("variables"),
            sql: format!("{}::jsonb, {}::jsonpath", quote(doc), quote(path)),
        })
    }

    fn call(&self, (oid, _, silent): (u32, &str, Option<bool>), columns: bool) -> Expr {
        let mut args = match columns {
            true => vec![Expr::Column(0), Expr::Column(1)],
            false => vec![Expr::lit(self.doc.clone()), Expr::lit(self.path.clone())],
        };
        if let Some(silent) = silent {
            args.extend([Expr::lit(self.vars.clone()), Expr::lit(Datum::Bool(silent))]);
        }
        Expr::Func {
            func: Func::by_oid(oid).expect("a function"),
            args,
        }
    }

    fn sql(&self, (_, name, silent): (u32, &str, Option<bool>)) -> String {
        let more = silent.map(|s| format!(", {}::jsonb, {s}", quote(VARS)));
        let sql = format!("{name}({}{})", self.sql, more.unwrap_or_default());
        format!("SELECT pg_temp.got({})", quote(&sql))
    }
}

fn random(rng: &mut Rng, n: usize) -> Vec<Asked> {
    let mut all = Vec::new();
    while all.len() < n {
        let mode = rng.pick(&["", "", "strict "]);
        let e = match rng.below(4) {
            0 => predicate(rng, ("$", false), 3),
            _ => expr(rng, ("$", false), 3),
        };
        all.extend(Asked::new(&document(rng, 3), &format!("{mode}{e}")));
    }
    all
}

fn queries(all: &[Asked]) -> Vec<String> {
    let each = all.iter().flat_map(|a| FUNCS.map(|f| a.sql(f)));
    each.collect()
}

fn ours(all: &[Asked]) -> Vec<String> {
    let each = all
        .iter()
        .flat_map(|a| FUNCS.map(|f| got(&a.call(f, false))));
    each.collect()
}

#[test]
fn paths_find_what_postgres_finds() {
    let mut rng = Rng::new(4005);
    let chosen = CHOSEN.iter();
    let mut all: Vec<Asked> = chosen
        .map(|(doc, path)| Asked::new(doc, path).unwrap_or_else(|| panic!("{path}")))
        .collect();
    all.extend(random(&mut rng, 400));
    let ours = ours(&all);
    recorded::check_answers("jsonpath_run", GOT, &queries(&all), &ours);
    // By the batch it is the same, for those that raise no error.
    for (n, f) in FUNCS.into_iter().enumerate() {
        let answers = ours.iter().skip(n).step_by(FUNCS.len());
        let (rows, answers): (Vec<&Asked>, Vec<&String>) = (all.iter().zip(answers))
            .filter(|(_, o)| *o == "null" || o.starts_with('='))
            .unzip();
        let column = |ty, of: &dyn Fn(&Asked) -> Datum| {
            let values: Vec<Datum> = rows.iter().map(|a| of(a)).collect();
            Column::from_datums(ty, &values).expect("a column")
        };
        let columns = vec![
            column(SqlType::JSONB, &|a| a.doc.clone()),
            column(SqlType::JSONPATH, &|a| a.path.clone()),
        ];
        let batch = Batch::new(columns, rows.len());
        let call = all[0].call(f, true);
        let done = eval(&call, &batch, Sel::All(rows.len()), &Env::default()).expect("answers");
        let Val::Col(done) = done else {
            panic!("a column");
        };
        for (i, answer) in answers.into_iter().enumerate() {
            let one = done.datum(i);
            let one = match one {
                Datum::Null => "null".into(),
                one => got(&Expr::lit(one)),
            };
            assert_eq!(&one, answer, "{}", rows[i].sql(f));
        }
    }
}

/// Filters one behind the other are not one inside the other, however many.
#[test]
fn filters_in_a_row_are_not_deep() {
    let path = format!("$[*]{}", " ? (@ > 1)".repeat(5_000));
    let asked = Asked::new("[1, 2, 3]", &path).expect("a path");
    assert_eq!(got(&asked.call(FUNCS[0], false)), "=[2, 3]");
}

/// What a path makes is let go one after another, not one inside another,
/// which would need a deep stack.
#[test]
fn a_path_may_make_many_values() {
    let doc = format!("[{}1]", "1,".repeat(400_000));
    let asked = Asked::new(&doc, "$[*].string() ? (@ == \"2\")").expect("a path");
    assert_eq!(got(&asked.call(FUNCS[0], false)), "=[]");
}

/// `PSCALE_FUZZ_SEEDS` rounds of 1,000 more, against a server.
#[test]
#[ignore = "asks a live Postgres (PSCALE_PG17)"]
fn random_paths_find_what_postgres_finds() {
    let conn = pg::conninfo().expect("PSCALE_PG17 names a Postgres 17");
    let rounds = std::env::var("PSCALE_FUZZ_SEEDS").map_or(4, |v| v.parse().expect("a number"));
    let mut found = 0;
    for seed in 0..rounds {
        let mut rng = Rng::new(0x4005_0000 + seed);
        let all = random(&mut rng, 1_000);
        let (queries, ours) = (queries(&all), ours(&all));
        let theirs = recorded::answers(&conn, GOT, &queries);
        let each = queries.iter().zip(ours.iter().zip(&theirs));
        let differ: Vec<_> = each.filter(|(_, (o, t))| o != t).take(20).collect();
        assert!(differ.is_empty(), "seed {seed}: {differ:#?}");
        found += ours
            .iter()
            .filter(|o| o.len() > 4 && o.starts_with('='))
            .count();
    }
    assert!(found > 1_000, "{found} answers with something in them");
}
