//! `tsvector`, `tsquery` and their functions against recorded answers of Postgres 17 (AC-102,
//! AC-103): every function of the table, casts, order and arrays. What a text becomes is
//! `pscale-text`'s to test over many more.

mod common;

use std::sync::Arc;

use common::recorded::{self, Session};
use pscale_exec::arrays::{ArrayFunc, ArrayOp};
use pscale_exec::expr::{BinaryOp, Expr, Func};
use pscale_exec::interrupt::{Interrupt, Reason};
use pscale_exec::memory::MemoryBudget;
use pscale_exec::scalar::Style;
use pscale_exec::scalar::eval::{Env, Patterns, eval_row};
use pscale_exec::scalar::search::{Configuration, config_oid};
use pscale_exec::types::{Datum, SqlType, TypeKind};

const VECTORS: [&str; 12] = [
    "",
    "a",
    "a:1A,2 b:3 cat:4,5B dog",
    "'b' 'a':1,1A 'c''d':16383",
    "'x\\\\y' \\'z:3C é:2",
    "fat:2,4 cat:3 rat:5A",
    "a:1 b:2 c:3 d:4B",
    "a:1D b:2D c:3D d:4D",
    "a:0",
    "a:x",
    "'a",
    "zebra ab abc",
];

const QUERIES: [&str; 14] = [
    "",
    "a",
    "'a' & b",
    "a & !b | cat:A",
    "fa:* & rat",
    "a <-> b",
    "a <2> c & !zebra",
    "!!(a | 'c''d')",
    "b & a",
    "a:*AB",
    "(a",
    "a b",
    "a <16385> b",
    "x\\\\y:cd",
];

const TEXTS: [&str; 9] = [
    "",
    "The quick brown foxes jumped over 2 lazy dogs",
    "Les chats mangeaient des souris; l'été",
    "a the of",
    "fat & (rats | !cats)",
    "\"supernovae stars\" -crab or nebulae",
    "http://example.com/a?b=c foo-bar@x.org 12.5e3 well-known",
    "stop words",
    "((",
];

const DOCUMENTS: [&str; 5] = [
    r#"{"a": "aaa bbb ddd ccc", "b": ["eee fff ggg", 12.50, true], "c": {"d": "hhh iii"}}"#,
    r#""A plain string of dogs""#,
    "[1, null, false, -1e3]",
    "{}",
    r#"[["cats \u0041bc"], {"keys running": "stopped"}]"#,
];

const FILTERS: [&str; 10] = [
    r#""all""#,
    r#""Key""#,
    r#"["string", "numeric"]"#,
    r#"["boolean"]"#,
    "[]",
    r#""wrong""#,
    "{}",
    "12",
    "null",
    r#"[["key"]]"#,
];

const LISTS: [&str; 7] = [
    "{}",
    "{a}",
    "{b,NULL,cat}",
    "{{a,b},{b,\"c'd\"}}",
    "{\"\"}",
    "{é,zebra,a,a}",
    "{A,b,D}",
];

const WEIGHTS: [&str; 8] = [
    "{0.1,0.2,0.4,1}",
    "{-1,0,0.5,NaN}",
    "{1,1,1,1,9}",
    "{0,0,0,1.5}",
    "{0,0,0}",
    "{{0,0},{0,0}}",
    "{0,NULL,0,0}",
    "{}",
];

fn text(s: &str, ty: SqlType) -> Expr {
    Expr::lit(Datum::Text(s.into())).cast(ty)
}

/// How a headline is to look.
const OPTIONS: [&str; 9] = [
    "",
    "MaxWords=4, MinWords = 1, shortword=0",
    "StartSel=<<, StopSel='>>\\\\it''s', MaxFragments=2,FragmentDelimiter=\"; \"",
    "HighlightAll=on StartSel=007",
    "MaxWords=1",
    "MaxWords=0x7_0",
    "MaxWords=99999999999x",
    "Colour=red",
    "MinWords",
];

const FOUND: [&str; 7] = [
    "",
    "cat",
    "fox:* | supernova:* | chat",
    "'2' <2> dog",
    "www.a.org & cat",
    "!cat",
    "strings & 'quoted'",
];

const LONG: [&str; 5] = [
    "",
    "The quick brown foxes jumped over 2 lazy dogs. <i>A cat</i> &amp; a well-known supernova, \
     http://www.a.org/b?c of 12.5 cats and les chats mangeaient",
    "nothing",
    "cat fox cat fox cat fox cat fox cat fox cat fox cat fox cat fox cat fox cat fox cat fox \
     cat fox cat fox cat fox cat fox cat fox cat fox cat fox cat fox cat fox cat fox cat fox",
    "a \"quoted\" \\ string of strings",
];

const MANY: [&str; 6] = [
    r#"{"cat": "cat and  a fox", "b": ["cats", 12.50, null, true, {"x":{} , "y" : []}], "a": "x"}"#,
    r#""A \"quoted\" string \u0041 of\ncats""#,
    "[1, null, false, -1e3]",
    "null",
    r#"[["one cat"], "two 2 dogs", [[]], "<b>&"]"#,
    "  {}",
];

/// What is tried for an argument.
fn values(func: Func, arg: usize) -> Vec<Expr> {
    let kind = func.args()[arg];
    let headline = func.name() == "ts_headline";
    let texts: &[&str] = match kind {
        TypeKind::Tsquery if headline => &FOUND,
        TypeKind::Text if headline && arg > 0 && func.args()[arg - 1] == TypeKind::Tsquery => {
            &OPTIONS
        }
        TypeKind::Text if headline => &LONG,
        TypeKind::Json | TypeKind::Jsonb if headline => &MANY,
        TypeKind::Regdictionary => &["3765", "12367", "12373", "12355", "12368", "0"],
        TypeKind::Tsvector => &VECTORS,
        TypeKind::Tsquery => &QUERIES,
        TypeKind::Text if func.args().contains(&TypeKind::Tsvector) => {
            &["a", "zebra", "", "nothing"]
        }
        TypeKind::Text => &TEXTS,
        TypeKind::Json => &DOCUMENTS,
        TypeKind::Jsonb if func.args().last() == Some(&kind) && func.name().starts_with("json") => {
            &FILTERS
        }
        TypeKind::Jsonb => &DOCUMENTS,
        TypeKind::Char => &["A", "b", "x", "", "é"],
        TypeKind::Int4 if func.name() == "tsquery_phrase" => &["0", "3", "16384", "16385", "-1"],
        TypeKind::Int4 => &["0", "1", "2", "4", "8", "16", "32", "63", "-1"],
        TypeKind::Regconfig => &["simple", "english", "pg_catalog.french", "99", "0"],
        k if k.element() == Some(TypeKind::Float4) => &WEIGHTS,
        k if k.element().is_some() => &LISTS,
        _ => unreachable!("no function takes {kind:?}"),
    };
    let one = |s: &&str| match kind {
        // The names are the server's to know.
        TypeKind::Regconfig => {
            let s = s.trim_start_matches("pg_catalog.");
            let oid = Configuration::named(s).map(config_oid);
            let oid = oid.unwrap_or_else(|| s.parse().expect("a number"));
            Expr::lit(Datum::Oid(oid)).cast(SqlType::of(kind))
        }
        TypeKind::Regdictionary => {
            Expr::lit(Datum::Oid(s.parse().expect("a number"))).cast(SqlType::of(kind))
        }
        _ => text(s, SqlType::of(kind)),
    };
    texts.iter().map(one).collect()
}

/// Every function over all of its first two arguments' values, and some of the others'.
fn calls(session: bool) -> Vec<Expr> {
    let mut out = Vec::new();
    for func in Func::all().filter(|f| common::is_search(*f) && (f.is_stable() || !session)) {
        let args: Vec<Vec<Expr>> = (0..func.args().len())
            .map(|arg| values(func, arg))
            .collect();
        if args.is_empty() {
            continue;
        }
        let all: usize = args.iter().map(Vec::len).product();
        // A step that is prime to most lengths goes over them all in turn.
        let step = (all / 200).max(1) | 1;
        for n in (0..all).step_by(step) {
            let mut n = n;
            let args = args.iter().map(|values| {
                let one = values[n % values.len()].clone();
                n /= values.len();
                one
            });
            let args = args.collect();
            out.push(Expr::Func { func, args });
        }
    }
    out
}

#[test]
fn functions_match_recorded_postgres() {
    let plain = Session {
        set: String::new(),
        style: Style::default(),
        cases: calls(false),
    };
    assert!(plain.cases.len() > 3_000, "{}", plain.cases.len());
    let french = Session {
        set: "SET default_text_search_config = 'pg_catalog.french';".into(),
        style: Style {
            search: Configuration::named("french").expect("a language"),
            ..Style::default()
        },
        cases: calls(true),
    };
    recorded::check_in("search_functions", &[plain, french]);
}

#[test]
fn values_match_recorded_postgres() {
    use BinaryOp::{Eq, Ge, Gt, IsDistinctFrom, Le, Lt, Ne};
    let mut out = Vec::new();
    for (kind, texts) in [
        (TypeKind::Tsvector, &VECTORS[..]),
        (TypeKind::Tsquery, &QUERIES[..]),
    ] {
        let ty = SqlType::of(kind);
        let array = SqlType::of(kind.array().expect("a kind that has arrays"));
        let quoted = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
        for a in texts {
            out.push(text(a, ty));
            out.push(text(a, ty).cast(SqlType::varchar(7)));
            out.push(text(a, ty).cast(SqlType::bpchar(9)));
            out.push(text(&format!("{{{},NULL}}", quoted(a)), array));
            for (n, b) in texts.iter().enumerate() {
                let op = [Eq, Ne, Lt, Le, Gt, Ge, IsDistinctFrom][n % 7];
                for op in [op, Lt] {
                    out.push(text(a, ty).binary(op, text(b, ty)));
                    let (a, b) = (quoted(a), quoted(b));
                    let list = |s: &str| text(&format!("{{{s},{b}}}"), array);
                    out.push(list(&a).binary(op, list(&b)));
                }
            }
        }
    }
    recorded::check("search_values", &out);
}

/// What compares elements of arrays compares these as their operators do.
#[test]
fn array_functions_match_recorded_postgres() {
    let queries = ["a", "a:A", "a:*", "b", "a & b", "a:B & b:*", "", "!a"];
    let vectors = ["a", "a:1", "a:1A", "b", "a b", "a:1 b:2", "", "a:1,2"];
    let named = |name: &'static str| ArrayFunc::all().filter(move |f| f.name() == name);
    let mut out = Vec::new();
    for (kind, items) in [(TypeKind::Tsquery, queries), (TypeKind::Tsvector, vectors)] {
        let one = SqlType::of(kind);
        let many = SqlType::of(kind.array().expect("a kind that has arrays"));
        let array = |n: usize| {
            let item = |k: usize| format!("\"{}\"", items[(n * k) % items.len()]);
            text(
                &format!("{{{},{},NULL,{},{}}}", item(1), item(2), item(3), item(5)),
                many,
            )
        };
        for f in [
            "array_position",
            "array_positions",
            "array_remove",
            "array_replace",
            "arrayoverlap",
            "arraycontains",
            "arraycontained",
            "array_larger",
        ]
        .into_iter()
        .flat_map(named)
        {
            let ty = match f.name() {
                "array_position" => SqlType::INT4,
                "array_positions" => SqlType::of(TypeKind::Int4.array().expect("arrays")),
                "array_remove" | "array_replace" | "array_larger" => many,
                _ => SqlType::BOOL,
            };
            for (a, b) in (0..items.len()).flat_map(|a| (0..items.len()).map(move |b| (a, b))) {
                let args = f.args(kind).expect("every kind has arrays");
                let args = args.into_iter().enumerate().map(|(i, k)| match k {
                    k if k == kind => text(items[(b + i) % items.len()], one),
                    TypeKind::Int4 => Expr::lit(Datum::Int4(2)),
                    // The second is shorter, so that it is found in some.
                    _ if i == 1 => text(&format!("{{\"{}\"}}", items[b]), many),
                    _ => array(a),
                });
                let args = args.collect();
                let op = ArrayOp::Call(f);
                out.push(Expr::Array { op, args, ty });
            }
        }
    }
    recorded::check("search_arrays", &out);
}

/// What the numbers stand for is the same here and in Postgres.
#[test]
fn configurations_have_the_numbers_of_postgres() {
    let oid = |name| config_oid(Configuration::named(name).expect(name));
    assert_eq!(oid("simple"), 3748);
    assert_eq!(oid("arabic"), 12_356);
    assert_eq!(oid("english"), 12_368);
    assert_eq!(oid("yiddish"), 12_410);
}

/// A search takes its memory from the query's.
#[test]
fn a_long_text_is_refused_without_memory() {
    let long: String = (0..200_000).map(|n| format!("w{n} ")).collect();
    let func = |oid| Func::by_oid(oid).expect("a function");
    let call = Expr::Func {
        func: func(3749),
        args: vec![Expr::lit(Datum::Text(long.into()))],
    };
    let run = |bytes| {
        let budget = MemoryBudget::new(bytes);
        let env = Env {
            budget: Some(&budget),
            ..Env::default()
        };
        let state = eval_row(&call, &[], &env).map_err(|e| e.state.code());
        assert_eq!(budget.used(), 0);
        state.map(|_| ())
    };
    assert_eq!(run(1 << 20), Err("53200"));
    // There is enough here to find that no vector is so long.
    assert_eq!(run(1 << 30), Err("54000"));
    let long = format!("{}a", "!".repeat(100_000));
    let budget = MemoryBudget::new(1 << 20);
    let env = Env {
        budget: Some(&budget),
        ..Env::default()
    };
    let cast = text(&long, SqlType::of(TypeKind::Tsquery));
    let state = eval_row(&cast, &[], &env).map_err(|e| e.state.code());
    assert_eq!(state.map(|_| ()), Err("53200"));
    assert_eq!(budget.used(), 0);
}

/// A document of many parts is as long to read as one text, whether the parts count or not.
#[test]
fn a_document_of_many_short_parts_can_be_stopped() {
    let interrupt = Arc::new(Interrupt::new());
    interrupt.set(Reason::Timeout);
    let patterns = Patterns::new(Some(interrupt));
    let env = Env {
        patterns: Some(&patterns),
        ..Env::default()
    };
    for part in ["\"zq\"", "1", "true", "[]", "{\"a\": null}"] {
        for (kind, oid) in [(TypeKind::Json, 4210), (TypeKind::Jsonb, 4209)] {
            let run = |parts: usize| {
                let whole = format!("[{}]", vec![part; parts].join(","));
                let document = text(&whole, SqlType::of(kind));
                let document = eval_row(&document, &[], &Env::default()).unwrap();
                let call = Expr::Func {
                    func: Func::by_oid(oid).expect("a function"),
                    args: vec![Expr::lit(document)],
                };
                eval_row(&call, &[], &env)
            };
            assert!(run(10).is_ok(), "{part}");
            assert_eq!(run(2_000), Err(Reason::Timeout.error()), "{part} {oid}");
        }
    }
}

/// What a headline of one string takes is given back before the next.
#[test]
fn a_document_of_many_strings_needs_no_more_than_one() {
    let query = (0..100).map(|n| format!("w{n}")).collect::<Vec<_>>();
    let query = text(&query.join("|"), SqlType::of(TypeKind::Tsquery));
    for (kind, oid) in [(TypeKind::Json, 4207), (TypeKind::Jsonb, 4203)] {
        let whole = format!("[{}]", vec!["\"a\""; 20_000].join(","));
        let options = Datum::Text("MaxWords=9, MinWords=1".into());
        let call = Expr::Func {
            func: Func::by_oid(oid).expect("a function"),
            args: vec![
                text(&whole, SqlType::of(kind)),
                query.clone(),
                Expr::lit(options),
            ],
        };
        let budget = MemoryBudget::new(4 << 20);
        let env = Env {
            budget: Some(&budget),
            ..Env::default()
        };
        assert!(eval_row(&call, &[], &env).is_ok(), "{kind:?}");
        assert_eq!(budget.used(), 0);
    }
}

/// What a dictionary makes of a word is there twice, in its buffer and in the result.
#[test]
fn a_long_word_counts_in_every_buffer() {
    let word = Datum::Text("w".repeat(1 << 20).into());
    let simple = Datum::Word(TypeKind::Regdictionary, 3765);
    let call = Expr::Func {
        func: Func::by_oid(3723).expect("a function"),
        args: vec![Expr::lit(simple), Expr::lit(word)],
    };
    for (bytes, is_enough) in [(5 << 19, false), (1 << 23, true)] {
        let budget = MemoryBudget::new(bytes);
        let env = Env {
            budget: Some(&budget),
            ..Env::default()
        };
        assert_eq!(eval_row(&call, &[], &env).is_ok(), is_enough);
        assert_eq!(budget.used(), 0);
    }
}
