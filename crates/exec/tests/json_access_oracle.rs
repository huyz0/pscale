//! What is found in `json` and `jsonb` by key, by place and by path, against
//! recorded answers of Postgres 17 (AC-201).

mod common;

use common::recorded;
use pscale_exec::ExecError;
use pscale_exec::arrays::{ArrayFunc, ArrayOp};
use pscale_exec::expr::{Expr, Func};
use pscale_exec::scalar::Style;
use pscale_exec::scalar::eval::{Env, eval_row};
use pscale_exec::scalar::ops::{cast, to_text};
use pscale_exec::testgen::{Rng, json};
use pscale_exec::types::{Datum, SqlType, TypeKind};

/// An expression's text, or the error it raises.
const GOT: &str = r"
CREATE FUNCTION pg_temp.got(e text) RETURNS text LANGUAGE plpgsql AS $f$
DECLARE r text; d text; s text; m text;
BEGIN
  EXECUTE 'SELECT (' || e || ')::text' INTO r;
  RETURN coalesce('=' || r, 'null');
EXCEPTION WHEN others THEN
  GET STACKED DIAGNOSTICS s = RETURNED_SQLSTATE, m = MESSAGE_TEXT, d = PG_EXCEPTION_DETAIL;
  RETURN s || '|' || m || '|' || d;
END $f$;
";

fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

fn text(s: &str) -> Expr {
    Expr::lit(Datum::Text(s.into()))
}

fn got(e: &Expr) -> String {
    let show = |d: Datum| match d {
        Datum::Null => "null".into(),
        d => {
            let mut s = String::from("=");
            to_text(&d, &Style::default(), &mut s);
            s
        }
    };
    let refused = |e: ExecError| {
        let detail = e.detail.as_deref().unwrap_or_default();
        format!("{}|{}|{detail}", e.state.code(), e.message)
    };
    eval_row(e, &[], &Env::default()).map_or_else(refused, show)
}

/// Every function of a document, a key, a place and a path, as Postgres
/// writes it and as it is here.
fn questions(doc: &str, key: &str, at: i32, path: &[Option<&str>]) -> Vec<(String, Expr)> {
    let texts = SqlType::of(TypeKind::Text.array().expect("text[]"));
    let elements = path.iter().map(|p| match p {
        Some(p) => text(p),
        None => Expr::null(SqlType::TEXT),
    });
    let array = Expr::Array {
        op: ArrayOp::Build { nested: false },
        args: elements.collect(),
        ty: texts,
    };
    let list: Vec<String> = path
        .iter()
        .map(|p| p.map_or("null".into(), quote))
        .collect();
    let list = format!("array[{}]::text[]", list.join(","));
    let mut all = Vec::new();
    for (name, ty) in [("json", SqlType::JSON), ("jsonb", SqlType::JSONB)] {
        // Not every text that is a `json` is a `jsonb`.
        let made = cast(&Datum::Text(doc.into()), ty, &Env::default());
        let Ok(value) = made else { continue };
        let value = Expr::Literal { value, ty };
        let sql = format!("{}::{name}", quote(doc));
        let call = |oid: u32, more: Option<Expr>| Expr::Func {
            func: Func::by_oid(oid).expect("a function"),
            args: [value.clone()].into_iter().chain(more).collect(),
        };
        let of_path = |oid: u32, ty| Expr::Array {
            op: ArrayOp::Call(ArrayFunc::by_oid(oid).expect("a function")),
            args: vec![value.clone(), array.clone()],
            ty,
        };
        let int = Expr::lit(Datum::Int4(at));
        let oids: [u32; 8] = match name {
            "json" => [3947, 3948, 3949, 3950, 3951, 3953, 3968, 3956],
            _ => [3478, 3214, 3215, 3216, 3217, 3940, 3210, 3207],
        };
        let [
            get,
            get_text,
            element,
            element_text,
            along,
            along_text,
            kind,
            len,
        ] = oids;
        all.push((
            format!("{sql} -> {}", quote(key)),
            call(get, Some(text(key))),
        ));
        all.push((
            format!("{sql} ->> {}", quote(key)),
            call(get_text, Some(text(key))),
        ));
        all.push((format!("{sql} -> ({at})"), call(element, Some(int.clone()))));
        all.push((format!("{sql} ->> ({at})"), call(element_text, Some(int))));
        all.push((format!("{sql} #> {list}"), of_path(along, ty)));
        all.push((
            format!("{sql} #>> {list}"),
            of_path(along_text, SqlType::TEXT),
        ));
        all.push((format!("{name}_typeof({sql})"), call(kind, None)));
        all.push((format!("{name}_array_length({sql})"), call(len, None)));
        if name == "jsonb" {
            all.push((
                format!("{sql} ? {}", quote(key)),
                call(4047, Some(text(key))),
            ));
            all.push((format!("{sql} ?| {list}"), of_path(4048, SqlType::BOOL)));
            all.push((format!("{sql} ?& {list}"), of_path(4049, SqlType::BOOL)));
        }
    }
    all
}

const KEYS: [&str; 12] = [
    "", "a", "b", "c", "ab", "é", "a b", "null", "1", "\n\"", "😄", "zz",
];

const PLACES: [&str; 14] = [
    "0",
    "1",
    "2",
    "-1",
    "-2",
    "-4",
    " 1",
    "+1",
    "1 ",
    "\u{b}0",
    "- 1",
    "0x1",
    "99999999999",
    "-2147483648",
];

/// A document, a key, a place and a path.
type Question = (
    &'static str,
    &'static str,
    i32,
    &'static [Option<&'static str>],
);

const CHOSEN: &[Question] = &[
    ("1", "a", 0, &[]),
    ("  \"x\\u0041\\n\"  ", "a", -1, &[]),
    ("  null ", "", 1, &[]),
    (" {\"a\" : 1 } ", "a", i32::MIN, &[]),
    (" [1 , 2 ] ", "1", i32::MAX, &[]),
    ("\"a\"", "a", 0, &[Some("a")]),
    (
        "{\"a\":{\"b\":1},\"a\":{\"c\":2}}",
        "a",
        0,
        &[Some("a"), Some("b")],
    ),
    ("{\"a\":{\"b\":1},\"a\":3}", "a", 0, &[Some("a"), Some("b")]),
    (
        "{\"a\":[1,2,3],\"a\":[1,2]}",
        "a",
        0,
        &[Some("a"), Some("-1")],
    ),
    (
        "{\"x\":[1,2,3],\"a\":[5,6,7,8]}",
        "a",
        0,
        &[Some("a"), Some("-1")],
    ),
    (
        "{\"x\":[1],\"a\":[5,6,7,8]}",
        "x",
        0,
        &[Some("a"), Some("-2")],
    ),
    ("[[1,2,3],[4,5],[6]]", "a", -3, &[Some("1"), Some("-1")]),
    (
        "[[1,[2]],[4,[5,6]]]",
        "a",
        -1,
        &[Some("-1"), Some("-1"), Some("-1")],
    ),
    ("{\"a\":[1,2]}", "a", 0, &[Some("a"), None]),
    ("{\"a\":\"\\u0000\",\"b\":1}", "b", 0, &[Some("b")]),
    ("[1,\"\\ud800\"]", "b", 0, &[Some("0")]),
    ("[\"\\\\u0000\"]", "b", 0, &[Some("0")]),
    ("{\"a\\\\b\":1,\"\\u0061\":2}", "a\\b", 0, &[Some("a")]),
    (
        "{\"a\":[],\"b\":{},\"c\":[[]]}",
        "c",
        0,
        &[Some("c"), Some("0")],
    ),
    (
        "{\"a\":{\"b\":{\"c\":{\"d\":{\"e\":{\"f\":[7,\"]\"]}}}}}}",
        "a",
        0,
        &[
            Some("a"),
            Some("b"),
            Some("c"),
            Some("d"),
            Some("e"),
            Some("f"),
            Some("-1"),
        ],
    ),
];

/// A document that mostly has parts to be found.
fn document(rng: &mut Rng) -> String {
    let part = |rng: &mut Rng| match rng.below(3) {
        0 => json(rng),
        1 => format!("[{}, {},{}]", json(rng), json(rng), json(rng)),
        _ => format!(
            "{{\"a\":{}, \"b\" :{},\"a\": {}}}",
            json(rng),
            json(rng),
            json(rng)
        ),
    };
    let (x, y, z) = (part(rng), part(rng), part(rng));
    match rng.below(4) {
        0 => x,
        1 => format!("[{x},{y} , {z}]"),
        _ => format!("{{\"a\":{x},\"b\":{y},\"a\":{z}}}"),
    }
}

#[test]
fn values_are_found_where_postgres_finds_them() {
    let mut rng = Rng::new(207);
    let mut asked = Vec::new();
    for (doc, key, at, path) in CHOSEN {
        asked.extend(questions(doc, key, *at, path));
    }
    for _ in 0..120 {
        let doc = document(&mut rng);
        let (key, at) = (rng.pick(&KEYS), rng.below(8) as i32 - 4);
        let path: Vec<_> = (0..rng.below(4))
            .map(|_| match rng.below(12) {
                0 => None,
                1..6 => Some(rng.pick(&PLACES[..5])),
                6 => Some(rng.pick(&PLACES)),
                7 => Some(rng.pick(&KEYS)),
                _ => Some(rng.pick(&["a", "b"])),
            })
            .collect();
        asked.extend(questions(&doc, key, at, &path));
    }
    let queries: Vec<String> = asked
        .iter()
        .map(|(sql, _)| format!("SELECT pg_temp.got({})", quote(sql)))
        .collect();
    let ours: Vec<String> = asked.iter().map(|(_, e)| got(e)).collect();
    recorded::check_answers("json_access", GOT, &queries, &ours);
}
