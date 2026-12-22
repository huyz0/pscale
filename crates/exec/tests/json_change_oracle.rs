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

const PATHS: [&[Option<&str>]; 12] = [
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
    let ours: Vec<String> = asked.iter().map(|(_, e)| got(e)).collect();
    whole(&asked);
    let queries: Vec<String> = asked
        .iter()
        .map(|(sql, _)| format!("SELECT pg_temp.got({})", quote(sql)))
        .collect();
    recorded::check_answers("json_change", GOT, &queries, &ours);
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
