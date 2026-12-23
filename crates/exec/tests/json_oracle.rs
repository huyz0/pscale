//! `json` and `jsonb` against recorded answers of Postgres 17: which texts
//! are JSON and what is wrong with the others, how documents print, compare
//! and contain each other, and their casts (AC-201 to AC-203).

mod common;

use common::recorded;
use pscale_exec::ExecError;
use pscale_exec::expr::{Expr, Func};
use pscale_exec::scalar::Style;
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::ops::{cast, cmp, to_text};
use pscale_exec::testgen::{Rng, json};
use pscale_exec::types::{Datum, SqlType, TypeKind};

/// What a text is read as, or all that is said about it.
const READ: &str = r"
CREATE FUNCTION pg_temp.reads(t text, ty text) RETURNS text LANGUAGE plpgsql AS $f$
DECLARE r text; d text; c text; s text; m text;
BEGIN
  EXECUTE format('SELECT CAST(CAST($1 AS %s) AS text)', ty) INTO r USING t;
  RETURN r;
EXCEPTION WHEN others THEN
  GET STACKED DIAGNOSTICS s = RETURNED_SQLSTATE, m = MESSAGE_TEXT,
    d = PG_EXCEPTION_DETAIL, c = PG_EXCEPTION_CONTEXT;
  c := split_part(c, E'\nSQL statement', 1);
  RETURN s || '|' || m || '|' || d || '|' || CASE WHEN c LIKE 'JSON data%' THEN c ELSE '' END;
END $f$;
";

const TEXTS: &[&str] = &[
    "0e2000000000",
    "0e1073741823",
    "0e1073741824",
    "0e-1073741824",
    "0e2147483648",
    "1e1073741823",
    // The part of a long line that is shown begins with a whole character.
    "[\"ééééééééééééééééééééééééééééééééééééé\", x]",
    "[\"aéééééééééééééééééééééééééééééééééééé\", x]",
    "[\"😄😄😄😄😄😄😄😄😄😄😄😄😄😄😄\", x]",
    "[\"a😄😄😄😄😄😄😄😄😄😄😄😄😄😄\", x]",
    "[\"日本語日本語日本語日本語日本語日本語\", x]",
    "[\"0123456789012345678901234567890123456789é\", x]",
    "[\"01234567890123456789012345678901234567890123\", x]",
    "",
    " ",
    "  1  ",
    "\"\"",
    "\"abc\"",
    "\"abc",
    "\"abc\ndef\"",
    "\"abc\tdef\"",
    "\"\u{1}\"",
    "\"\\n\\\"\\\\\"",
    "\"\\b\\f\\r\\t\\/\"",
    "\"\\v\"",
    "\"\\é\"",
    "\"\\",
    "\"\\u\"",
    "\"\\u00\"",
    "\"\\u000g\"",
    "\"\\u0045\"",
    "\"\\u0000\"",
    "\"\\u000é\"",
    "\"\\u004",
    "\"\\uaBcD\"",
    "\"\\u001f\\u007f\"",
    "\"\\ud83d\\ude04\\ud83d\\udc36\"",
    "\"\\ud83d\\ud83d\"",
    "\"\\ude04\\ud83d\"",
    "\"\\ud83dX\"",
    "\"\\ud83d\\n\"",
    "\"\\ud83d\"",
    "\"\\ude04X\"",
    "\"\\ud83d\\u0061\"",
    "\"the Copyright \\u00a9 sign\"",
    "\"dollar \\\\u0024 character\"",
    "\"null \\\\u0000 escape\"",
    "1",
    "0",
    "01",
    "-0",
    "-",
    "-01",
    "+1",
    "0.1",
    "0.",
    ".1",
    "1.",
    "1.e1",
    "9223372036854775808",
    "1e100",
    "1.3e100",
    "1f2",
    "0.x1",
    "1.3ex100",
    "1e",
    "1e+",
    "1e-",
    "1E+2",
    "1.50e1",
    "1.50e-3",
    "1e-20",
    "123.456e-40",
    "0e50",
    "0e-50",
    "0.00000000000000000000000000000000000000000000001",
    "-0.0000",
    "1e16383",
    "1e131071",
    "1e131072",
    "0e200000",
    "1e-16383",
    "1e-16384",
    "1e99999999999",
    "0.10000000000000000000000000000000000000000000000000",
    "[]",
    "[[[]]]",
    "[1,2]",
    "[1,2,]",
    "[1,2",
    "[1,[2]",
    "[,1]",
    "[1 2]",
    "[1}",
    "{}",
    "{\"abc\":1}",
    "{1:\"abc\"}",
    "{\"abc\",1}",
    "{\"abc\"=1}",
    "{\"abc\"::1}",
    "{\"abc\":1,\"def\":2,\"ghi\":[3,4],\"hij\":{\"klm\":5,\"nop\":[6]}}",
    "{\"abc\":1:2}",
    "{\"abc\":1,3}",
    "{\"abc\":1,}",
    "{\"abc\":}",
    "{\"abc\"}",
    "{\"abc\"",
    "{",
    "{]",
    "}",
    "]",
    ":",
    ",",
    "true",
    "false",
    "null",
    " true ",
    "true false",
    "true, false",
    "truf",
    "trues",
    "TRUE",
    "nul",
    "é",
    "aé1_",
    "$",
    "'a'",
    "{\"a\":1} x",
    "{\"b\":2,\"a\":1,\"aa\":3,\"b\":4}",
    "{\"a\":[1,{\"a\":2,\"a\":3}],\"\":null}",
    "{\n\"one\": 1,\n\"two\":,\"two\",  -- ERROR extraneous comma before field \"two\"\n\"three\":\n true}",
    "{\n\"one\": 1,\n\"two\":\"two\",\n\"three\":\ntrue}",
    "{\n\"one\": 1,\n\"averyveryveryveryveryveryveryveryveryverylongfieldname\":}",
    "{\"averyveryveryveryveryéveryveryveryéveryveryverylongfieldname\" 1, \"more\": 2}",
    "[\"0123456789012345678901234567890123456789\", x]",
    "[\"01234567890123456789012345678901234567890\", x]",
    "[\"012345678901234567890123456789012345678901\", x]",
    "[\"0123456789012345678901234567890123456789012\", x]",
    "[\"01234567890123456789012345678901234567890123\", x]",
    "[\"012345678901234567890123456789012345678901234567\", x]",
    "[1, x\n, 2]",
    "[1, x\r, 2]",
];

/// A text with one or two characters taken out, put in or doubled.
fn broken(rng: &mut Rng) -> String {
    let mut text: Vec<char> = json(rng).chars().collect();
    for _ in 0..=rng.below(2) {
        let at = rng.below(text.len() as u64) as usize;
        match rng.below(3) {
            0 if text.len() > 1 => {
                text.remove(at);
            }
            1 => text.insert(at, text[at]),
            _ => {
                let c = rng.pick(&[
                    '"', '\\', '{', '}', '[', ']', ',', ':', 'x', '0', '.', '-', 'e', '\n', '\t',
                    'é', 'u', ' ',
                ]);
                text.insert(at, c);
            }
        }
    }
    text.into_iter().collect()
}

fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

fn shown(d: &Datum) -> String {
    let mut s = String::new();
    to_text(d, <&Style>::default(), &mut s);
    s
}

fn refusal(e: &ExecError) -> String {
    let part = |p: Option<&str>| p.unwrap_or_default().to_owned();
    let (detail, context) = (part(e.detail.as_deref()), part(e.context.as_deref()));
    format!("{}|{}|{detail}|{context}", e.state.code(), e.message)
}

#[test]
fn texts_are_read_and_refused_as_postgres_does() {
    let mut rng = Rng::new(107);
    let mut texts: Vec<String> = TEXTS.iter().map(|t| (*t).into()).collect();
    texts.extend((0..200).map(|_| json(&mut rng)));
    texts.extend((0..900).map(|_| broken(&mut rng)));
    let (mut queries, mut ours) = (Vec::new(), Vec::new());
    for t in &texts {
        for (name, ty) in [("json", SqlType::JSON), ("jsonb", SqlType::JSONB)] {
            queries.push(format!("SELECT pg_temp.reads({}, '{name}')", quote(t)));
            let read = cast(&Datum::Text(t.as_str().into()), ty, &Env::default());
            ours.push(read.map_or_else(|e| refusal(&e), |d| shown(&d)));
        }
    }
    recorded::check_answers("json_text", READ, &queries, &ours);
}

fn jsonb(text: &str) -> Datum {
    let text = Datum::Text(text.into());
    cast(&text, SqlType::JSONB, &Env::default()).expect("JSON")
}

/// Every two of these are compared, and looked for in each other.
const DOCUMENTS: &[&str] = &[
    "null",
    "\"\"",
    "\"a\"",
    "\"b\"",
    "\"ab\"",
    "\"é\"",
    "0",
    "-0.0",
    "1",
    "1.0",
    "-1",
    "10",
    "1e50",
    "1.0e50",
    "1.5e50",
    "-1e50",
    "1e-50",
    "false",
    "true",
    "[]",
    "[null]",
    "[1]",
    "[1.00]",
    "[1,2]",
    "[2,1]",
    "[1,1,2]",
    "[[1,2]]",
    "[[1,2],1]",
    "[[]]",
    "[{}]",
    "[\"a\"]",
    "[\"a\",\"b\"]",
    "[{\"a\":1}]",
    "[{\"a\":1,\"b\":2},{\"c\":3}]",
    "{}",
    "{\"a\":1}",
    "{\"a\":1.0}",
    "{\"a\":2}",
    "{\"b\":1}",
    "{\"aa\":1}",
    "{\"a\":1,\"b\":2}",
    "{\"b\":2,\"aa\":1}",
    "{\"a\":[1,2]}",
    "{\"a\":[2]}",
    "{\"a\":{\"b\":1,\"c\":null}}",
    "{\"a\":{\"b\":1}}",
    "{\"a\":null}",
];

#[test]
fn documents_compare_and_contain_as_postgres_says() {
    let mut rng = Rng::new(7);
    let mut pairs: Vec<(String, String)> = Vec::new();
    for a in DOCUMENTS {
        pairs.extend(DOCUMENTS.iter().map(|b| ((*a).into(), (*b).into())));
    }
    pairs.extend((0..1000).map(|_| (json(&mut rng), json(&mut rng))));
    let contains = Func::by_oid(4046).expect("jsonb_contains");
    let contained = Func::by_oid(4050).expect("jsonb_contained");
    let (mut queries, mut ours) = (Vec::new(), Vec::new());
    for (a, b) in &pairs {
        let (x, y) = (quote(a), quote(b));
        queries.push(format!(
            "SELECT concat_ws(' ', sign(jsonb_cmp({x}, {y})), jsonb_contains({x}, {y}), jsonb_contained({x}, {y}))"
        ));
        let args = [jsonb(a), jsonb(b)];
        let bool = |f: Func| shown(&f.call(&args, &Env::default()).expect("a boolean"));
        ours.push(format!(
            "{} {} {}",
            cmp(&args[0], &args[1]) as i32,
            &bool(contains)[..1],
            &bool(contained)[..1]
        ));
    }
    recorded::check_answers("json_pairs", "", &queries, &ours);
}

/// Long parts are joined: what is refused is a sum, not a product.
#[test]
fn long_documents_are_joined() {
    let long = |c: &str| c.repeat(20_000);
    let args = ["a", "b"].map(|c| jsonb(&format!("[\"{}\"]", long(c))));
    let join = Func::by_oid(3301).expect("jsonb_concat");
    let joined = join.call(&args, &Env::default()).expect("a document");
    let both = format!("[\"{}\", \"{}\"]", long("a"), long("b"));
    assert!(joined == jsonb(&both));
}

#[test]
fn casts_give_what_postgres_gives() {
    let text = |s: &str| Expr::lit(Datum::Text(s.into()));
    let of = |k| SqlType::of(k);
    let to = [
        SqlType::JSON,
        SqlType::JSONB,
        SqlType::TEXT,
        SqlType::varchar(5),
        SqlType::bpchar(5),
    ];
    let from_jsonb = [
        SqlType::BOOL,
        of(TypeKind::Int2),
        SqlType::INT4,
        SqlType::INT8,
        of(TypeKind::Float4),
        of(TypeKind::Float8),
        of(TypeKind::Numeric),
        SqlType::numeric(7, 2),
    ];
    let documents = [
        "null",
        "true",
        "false",
        "\"a\"",
        "\"1\"",
        "[1]",
        "[]",
        "{}",
        "{\"b\": 1, \"a\":  [2, null]}",
        "0",
        "1",
        "-1.5",
        "2.5",
        "12345",
        "32767.4",
        "32767.5",
        "-32768.5",
        "2147483647.5",
        "9223372036854775807",
        "9223372036854775807.5",
        "-9223372036854775808",
        "123456.789",
        "1e40",
        "1e400",
        "-1e400",
        "1e-400",
        "1e-60",
        "12.50000000000000000000000000000000000000000",
        "12.50000000000000000000000000000000000000001",
        "99.49999999999999999999999999999999999999999",
        "0.000000000000000000000000000000000000000000005",
        "3.4028236e38",
    ];
    let mut cases = Vec::new();
    for d in documents {
        for ty in to {
            cases.push(text(d).cast(SqlType::JSON).cast(ty));
        }
        for ty in to.into_iter().chain(from_jsonb) {
            // A `numeric` holds 38 digits here.
            let long = d.trim_start_matches('-').len() > 38 || d.contains('e');
            if ty.kind != TypeKind::Numeric || !long {
                cases.push(text(d).cast(SqlType::JSONB).cast(ty));
            }
        }
    }
    cases.push(Expr::null(SqlType::JSONB).cast(SqlType::INT4));
    cases.push(Expr::null(SqlType::JSONB).cast(SqlType::JSON));
    cases.push(Expr::null(SqlType::JSON).cast(SqlType::JSONB));
    recorded::check("json_casts", &cases);
}
