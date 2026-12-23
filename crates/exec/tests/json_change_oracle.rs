//! `json` and `jsonb` joined, changed, stripped of nulls and made of texts,
//! against recorded answers of Postgres 17 (AC-201).

mod common;

use common::jsons::{GOT, document, got, quote, text, texts};
use common::recorded;
use pscale_exec::arrays::{ArrayFunc, ArrayOp};
use pscale_exec::expr::{Expr, Func};
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::ops::cast;
use pscale_exec::testgen::Rng;
use pscale_exec::types::{Datum, SqlType, TypeKind, jsonb};

/// Calls as Postgres writes them and as they are here.
type Asked = Vec<(String, Expr)>;

fn func(oid: u32, args: Vec<Expr>) -> Expr {
    let func = Func::by_oid(oid).expect("a function");
    Expr::Func { func, args }
}

fn of_array(oid: u32, args: Vec<Expr>, ty: SqlType) -> Expr {
    let op = ArrayOp::Call(ArrayFunc::by_oid(oid).expect("a function"));
    Expr::Array { op, args, ty }
}

/// A document as Postgres writes it and as it is here, if it is a `ty`.
fn literal(doc: &str, ty: SqlType) -> Option<(String, Expr)> {
    let value = cast(&Datum::Text(doc.into()), ty, &Env::default()).ok()?;
    let name = if ty == SqlType::JSON { "json" } else { "jsonb" };
    let sql = format!("{}::{name}", quote(doc));
    Some((sql, Expr::Literal { value, ty }))
}

fn flag(b: bool) -> Expr {
    Expr::lit(Datum::Bool(b))
}

/// Every function that changes a document.
fn changes(doc: &str, other: &str, at: i32, path: &[Option<&str>], asked: &mut Asked) {
    if let Some((j, value)) = literal(doc, SqlType::JSON) {
        asked.push((format!("json_strip_nulls({j})"), func(3261, vec![value])));
    }
    let of = literal(doc, SqlType::JSONB).zip(literal(other, SqlType::JSONB));
    let Some(((j, value), (new, new_value))) = of else {
        return;
    };
    let (list, array) = texts(path);
    let key = path.iter().flatten().next().copied().unwrap_or("a");
    let one = |more: Vec<Expr>| [vec![value.clone()], more].concat();
    asked.push((format!("jsonb_strip_nulls({j})"), func(3262, one(vec![]))));
    asked.push((
        format!("{j} || {new}"),
        func(3301, one(vec![new_value.clone()])),
    ));
    asked.push((
        format!("{j} - {}::text", quote(key)),
        func(3302, one(vec![text(key)])),
    ));
    asked.push((
        format!("{j} - ({at})"),
        func(3303, one(vec![Expr::lit(Datum::Int4(at))])),
    ));
    let paths = |oid: u32, more: Vec<Expr>| {
        of_array(
            oid,
            one([vec![array.clone()], more].concat()),
            SqlType::JSONB,
        )
    };
    asked.push((format!("{j} - {list}"), paths(3343, vec![])));
    asked.push((format!("{j} #- {list}"), paths(3304, vec![])));
    for on in [false, true] {
        let more = vec![new_value.clone(), flag(on)];
        asked.push((
            format!("jsonb_set({j}, {list}, {new}, {on})"),
            paths(3305, more.clone()),
        ));
        asked.push((
            format!("jsonb_insert({j}, {list}, {new}, {on})"),
            paths(3579, more),
        ));
    }
}

/// `jsonb_set_lax` for each thing that a null may stand for.
fn lax(doc: &str, path: &[Option<&str>], asked: &mut Asked) {
    let (j, value) = literal(doc, SqlType::JSONB).expect("a jsonb");
    let (list, array) = texts(path);
    let whats = [
        "raise_exception",
        "use_json_null",
        "delete_key",
        "return_target",
        "other",
        "null",
    ];
    for what in whats {
        for new in ["null", "'5'"] {
            for on in ["true", "false", "null"] {
                let null = Expr::null(SqlType::JSONB);
                let new_value = literal(new.trim_matches('\''), SqlType::JSONB);
                let args = vec![
                    value.clone(),
                    array.clone(),
                    match new {
                        "null" => null,
                        _ => new_value.expect("a jsonb").1,
                    },
                    match on {
                        "null" => Expr::null(SqlType::BOOL),
                        on => flag(on == "true"),
                    },
                    match what {
                        "null" => Expr::null(SqlType::TEXT),
                        what => text(what),
                    },
                ];
                let what = match what {
                    "null" => what.into(),
                    what => quote(what),
                };
                asked.push((
                    format!("jsonb_set_lax({j}, {list}, {new}::jsonb, {on}, {what})"),
                    of_array(5054, args, SqlType::JSONB),
                ));
            }
        }
    }
}

/// Objects of one array of keys and values in turn, and of two.
fn objects(a: &[Option<&str>], b: &[Option<&str>], asked: &mut Asked) {
    let ((x, x_value), (y, y_value)) = (texts(a), texts(b));
    for (name, one, two, ty) in [
        ("json_object", 3202, 3203, SqlType::JSON),
        ("jsonb_object", 3263, 3264, SqlType::JSONB),
    ] {
        asked.push((
            format!("{name}({x})"),
            of_array(one, vec![x_value.clone()], ty),
        ));
        asked.push((
            format!("{name}({x}, {y})"),
            of_array(two, vec![x_value.clone(), y_value.clone()], ty),
        ));
    }
}

/// A `text[]` written as a literal: for those of other dimensions.
fn written(array: &str) -> (String, Expr) {
    let ty = SqlType::of(TypeKind::Text.array().expect("text[]"));
    let value = cast(&Datum::Text(array.into()), ty, &Env::default()).expect("a text[]");
    (format!("'{array}'::text[]"), Expr::Literal { value, ty })
}

fn dimensions(asked: &mut Asked) {
    let arrays = [
        "{}",
        "{a}",
        "{a,b}",
        "{{a,b}}",
        "{{a,1},{b,NULL},{a,2}}",
        "{{NULL,1}}",
        "{{a,b,c}}",
        "{{a},{b}}",
        "{{{a,b}}}",
        "[3:4]={a,0}",
    ];
    let docs = ["{\"a\": {\"0\": 1}, \"b\": null}", "[1]", "3", "[]", "{}"];
    for a in arrays {
        let (x, x_value) = written(a);
        for (name, oid, ty) in [
            ("json_object", 3202, SqlType::JSON),
            ("jsonb_object", 3263, SqlType::JSONB),
        ] {
            let e = of_array(oid, vec![x_value.clone()], ty);
            asked.push((format!("{name}({x})"), e));
            for b in arrays {
                let (y, y_value) = written(b);
                let e = of_array(oid + 1, vec![x_value.clone(), y_value], ty);
                asked.push((format!("{name}({x}, {y})"), e));
            }
        }
        for doc in docs {
            let (j, value) = literal(doc, SqlType::JSONB).expect("a jsonb");
            for (op, oid) in [("-", 3343), ("#-", 3304)] {
                let args = vec![value.clone(), x_value.clone()];
                asked.push((format!("{j} {op} {x}"), of_array(oid, args, SqlType::JSONB)));
            }
            for (name, oid) in [("jsonb_set", 3305), ("jsonb_insert", 3579)] {
                let args = vec![value.clone(), x_value.clone(), value.clone(), flag(true)];
                asked.push((
                    format!("{name}({j}, {x}, {j}, true)"),
                    of_array(oid, args, SqlType::JSONB),
                ));
            }
        }
    }
}

const STEPS: [&str; 16] = [
    "0",
    "1",
    "-1",
    "2",
    "-2",
    "3",
    "-3",
    "-9",
    "9",
    " 1",
    "1 ",
    "x",
    "",
    "99999999999",
    "-2147483648",
    "2147483647",
];

const DOCS: [&str; 14] = [
    "1",
    "null",
    "\"a\"",
    "[]",
    "{}",
    "[null]",
    "{\"a\":null}",
    "[\"a\",\"b\",\"a\",[\"a\"]]",
    "{\"a\":{\"a\":{\"a\":null,\"b\":[null,{\"c\":null}]}},\"b\":[1,[2,3]]}",
    "{\"bb\":1,\"a\":2,\"ccc\":3,\"c\":4}",
    "{\"b\":5,\"a\":6,\"dd\":7,\"ccc\":{}}",
    "[1,[2,[3,[4]]]]",
    "{\"a\":\"\\u0041\\n\\\"\\/é\",\"\\u0062\":null , \"c\" : [ 1.50 , 1e2,true,false ] }",
    "[{\"a\":null},{\"b\":{\"c\":null}},{\"a\":null,\"a\":1,\"d\":null}]",
];

const PATHS: [&[Option<&str>]; 16] = [
    &[],
    &[Some("a")],
    &[None],
    &[Some("a"), None],
    &[Some("0")],
    &[Some("-1")],
    &[Some("zz"), None],
    &[Some("a"), Some("a"), Some("b"), Some("1"), Some("c")],
    &[Some("b"), Some("1"), Some("-9")],
    &[Some("b"), Some("x")],
    &[Some("b"), Some("0"), None],
    &[Some("1"), Some("1"), Some("1"), Some("0")],
    &[Some("c")],
    &[Some("bb")],
    &[Some("ccc")],
    &[Some("b"), Some("1"), Some("1")],
];

#[test]
fn documents_change_as_in_postgres() {
    let mut rng = Rng::new(301);
    let mut asked = Vec::new();
    for (i, doc) in DOCS.iter().enumerate() {
        for (n, path) in PATHS.iter().enumerate() {
            let other = DOCS[(i + n) % DOCS.len()];
            changes(doc, other, n as i32 - 5, path, &mut asked);
        }
    }
    for doc in ["{\"a\":1,\"b\":[1]}", "[]", "7"] {
        for path in [
            &[Some("a")][..],
            &[Some("n")],
            &[Some("b"), Some("0")],
            &[None],
        ] {
            lax(doc, path, &mut asked);
        }
    }
    dimensions(&mut asked);
    for _ in 0..60 {
        let (doc, other) = (document(&mut rng), document(&mut rng));
        let step = |rng: &mut Rng| match rng.below(12) {
            0 => None,
            1..5 => Some(rng.pick(&STEPS[..5])),
            5 => Some(rng.pick(&STEPS)),
            _ => Some(rng.pick(&["a", "b", "", "c"])),
        };
        let path: Vec<_> = (0..rng.below(4)).map(|_| step(&mut rng)).collect();
        changes(&doc, &other, rng.below(8) as i32 - 4, &path, &mut asked);
        let more: Vec<_> = path.iter().map(|_| step(&mut rng)).collect();
        objects(&path, &more, &mut asked);
    }
    check("json_change", GOT, &asked);
}

/// `SET j[a][b] = v` for the subscripts `p`, the first a number if `n`.
const SET_JSON: &str = "\
CREATE FUNCTION pg_temp.set_json(j jsonb, n boolean, p text[], v jsonb) RETURNS jsonb \
LANGUAGE plpgsql AS $f$ BEGIN \
CASE WHEN n AND cardinality(p) = 1 THEN j[p[1]::int] := v; \
WHEN n AND cardinality(p) = 2 THEN j[p[1]::int][p[2]] := v; \
WHEN n THEN j[p[1]::int][p[2]][p[3]] := v; \
WHEN cardinality(p) = 1 THEN j[p[1]] := v; \
WHEN cardinality(p) = 2 THEN j[p[1]][p[2]] := v; \
WHEN cardinality(p) = 3 THEN j[p[1]][p[2]][p[3]] := v; \
ELSE j[p[1]][p[2]][p[3]][p[4]] := v; END CASE; RETURN j; END $f$;";

/// Assigns `new` to a part of `doc`.
fn assigned(doc: Option<&str>, path: &[Option<&str>], new: Option<&str>, asked: &mut Asked) {
    let jsonb = |doc: Option<&str>| match doc {
        Some(d) => literal(d, SqlType::JSONB).expect("a jsonb"),
        None => ("NULL::jsonb".into(), Expr::null(SqlType::JSONB)),
    };
    let ((j, value), (v, new)) = (jsonb(doc), jsonb(new));
    let (list, path_value) = texts(path);
    let number = |p: Option<&str>| p.is_none_or(|p| p.parse::<i32>().is_ok());
    for numbered in [false, true] {
        if numbered && !(number(path[0]) && path.len() < 4) {
            continue;
        }
        let e = Expr::Array {
            op: ArrayOp::SetJson { numbered },
            args: vec![value.clone(), path_value.clone(), new.clone()],
            ty: SqlType::JSONB,
        };
        asked.push((format!("pg_temp.set_json({j}, {numbered}, {list}, {v})"), e));
    }
}

#[test]
fn parts_are_assigned_to_as_in_postgres() {
    let mut rng = Rng::new(733);
    let mut asked = Vec::new();
    let paths = [
        &[Some("a")][..],
        &[Some("0")],
        &[Some("3")],
        &[Some("-1")],
        &[Some("-9")],
        &[None],
        &[Some("a"), None],
        &[Some("a"), Some("a"), Some("2"), Some("c")],
        &[Some("b"), Some("5"), Some("-3"), Some("x")],
        &[Some("2"), Some("1"), Some("1")],
        &[Some("zz"), Some("2"), Some("k"), Some("0")],
    ];
    for doc in DOCS {
        for (path, new) in paths.iter().zip(DOCS.iter().cycle()) {
            assigned(Some(doc), path, Some(new), &mut asked);
        }
    }
    for path in paths {
        assigned(None, path, Some("[1]"), &mut asked);
        assigned(None, path, None, &mut asked);
        assigned(Some("{\"a\": [1]}"), path, None, &mut asked);
    }
    for _ in 0..rounds(400) {
        let (doc, new) = (document(&mut rng), document(&mut rng));
        let mut step = || match rng.below(12) {
            0 => None,
            1..5 => Some(rng.pick(&STEPS[..7])),
            5 => Some(rng.pick(&["9", " 1", "1 ", "x", "", "20", "99999999999"])),
            _ => Some(rng.pick(&["a", "b", "", "c"])),
        };
        let steps = [step(), step(), step(), step()];
        let len = 1 + rng.below(4) as usize;
        assigned(Some(&doc), &steps[..len], Some(&new), &mut asked);
    }
    check("json_assign", &format!("{GOT}{SET_JSON}"), &asked);
}

/// Nulls up to a place far behind an array's end are counted before they are made.
#[test]
fn places_far_away_are_refused() {
    for path in [["99999999", "0"], ["0", "99999999"]] {
        let mut asked = Vec::new();
        assigned(Some("[[1]]"), &path.map(Some), Some("2"), &mut asked);
        for (sql, e) in &asked {
            let done = got(e);
            assert!(done.starts_with("54000|"), "{sql}: {}", &done[..40]);
        }
    }
}

/// Numbers about the ends of what the integers and 38 digits hold.
const NUMBERS: [&str; 28] = [
    "0",
    "5000000000.0000000000000000000000000000000000000000",
    "-7000.0000000000000000000000000000000000000000000",
    "0.0012345678901234567890123456789012345678901234567",
    "-0.0000500000000000000000000000000000000000000000000",
    "-0.0",
    "0.5",
    "-0.5",
    "2.5",
    "32767.4",
    "32767.5",
    "2147483647.49",
    "-2147483648.5",
    "9223372036854775807",
    "9223372036854775807.4",
    "9223372036854775807.5",
    "-9223372036854775808.4",
    "-9223372036854775809",
    "1e20",
    "1e-40",
    "0.4999999999999999999999999999999999999999999999",
    "0.5000000000000000000000000000000000000000000001",
    "-0.5000000000000000000000000000000000000000000001",
    "12.500000000000000000000000000000000000000000000",
    "-1234.49999999999999999999999999999999999999999999",
    "9223372036854775806.500000000000000000000000000001",
    "99999999999999999999.0000000000000000000000000001",
    "100000000000000000000000000000000000000000000000",
];

/// What documents are printed as, are called, and are as numbers.
#[test]
fn documents_are_shown_as_in_postgres() {
    let mut rng = Rng::new(3306);
    let mut docs: Vec<String> = DOCS.iter().map(|d| (*d).into()).collect();
    docs.extend(["true", " false", "\"\"", "-1", "\n null", " [[[]], {}]"].map(Into::into));
    docs.extend((0..30).map(|_| document(&mut rng)));
    docs.extend(NUMBERS.map(Into::into));
    let mut asked = Vec::new();
    // A key that is there twice before the last step of a path.
    for path in [["a", "0"], ["a", "1"], ["a", "-1"], ["a", "2"]] {
        let docs = [
            "{\"a\":[1,5],\"a\":[2]}",
            "{\"a\":[1],\"b\":0,\"a\":[2,3]}",
            "{\"a\":{\"0\":1,\"0\":2},\"a\":7}",
        ];
        for doc in docs {
            let (j, value) = literal(doc, SqlType::JSON).expect("a json");
            let (list, array) = texts(&path.map(Some));
            let args = vec![value, array];
            asked.push((
                format!("{j} #> {list}"),
                of_array(3951, args, SqlType::JSON),
            ));
        }
    }
    for doc in &docs {
        if let Some((j, value)) = literal(doc, SqlType::JSON) {
            asked.push((format!("json_typeof({j})"), func(3968, vec![value])));
        }
        if let Some((j, value)) = literal(doc, SqlType::JSONB) {
            asked.push((
                format!("jsonb_typeof({j})"),
                func(3210, vec![value.clone()]),
            ));
            asked.push((format!("jsonb_pretty({j})"), func(3306, vec![value])));
        }
    }
    for number in NUMBERS {
        let (j, value) = literal(number, SqlType::JSONB).expect("a number");
        for (name, ty) in [
            ("int2", SqlType::INT2),
            ("int4", SqlType::INT4),
            ("int8", SqlType::INT8),
            ("float8", SqlType::FLOAT8),
        ] {
            asked.push((format!("({j})::{name}"), value.clone().cast(ty)));
        }
    }
    check("json_shown", GOT, &asked);
}

fn rounds(recorded: usize) -> usize {
    let asked = std::env::var("PSCALE_ROUNDS").ok();
    asked.and_then(|n| n.parse().ok()).unwrap_or(recorded)
}

/// Compares what is here with what Postgres answered.
fn check(name: &str, setup: &str, asked: &Asked) {
    let ours: Vec<String> = asked.iter().map(|(_, e)| got(e)).collect();
    whole(asked);
    let queries: Vec<String> = asked
        .iter()
        .map(|(sql, _)| format!("SELECT pg_temp.got({})", quote(sql)))
        .collect();
    recorded::check_answers(name, setup, &queries, &ours);
}

/// Every `jsonb` made is one that may be stored, and the same as its text
/// read again.
fn whole(asked: &Asked) {
    use pscale_exec::scalar::eval::eval_row;
    use pscale_exec::scalar::{Style, ops::to_text};
    for (sql, e) in asked {
        let Ok(made) = eval_row(e, &[], &Env::default()) else {
            continue;
        };
        let Datum::Jsonb(bytes) = &made else { continue };
        jsonb::JsonbRef::checked(bytes).unwrap_or_else(|| panic!("{sql}: a damaged document"));
        let mut text = String::new();
        to_text(&made, &Style::default(), &mut text);
        let again = cast(&Datum::Text(text.into()), SqlType::JSONB, &Env::default());
        assert_eq!(again.expect("a jsonb"), made, "{sql}");
    }
}
