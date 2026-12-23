//! Records of `json` and `jsonb` documents with the columns a query
//! declares, against what Postgres 17 gave: `json_to_record`,
//! `json_to_recordset` and their `jsonb` kin.

mod common;

use common::jsons::{quote, text};
use common::recorded;
use pscale_exec::Result;
use pscale_exec::expr::Expr;
use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::run_query;
use pscale_exec::plan::{PhysicalPlan, Query, SetCall};
use pscale_exec::scalar::eval::{Env, eval_row};
use pscale_exec::sets::SetFunc;
use pscale_exec::testgen::source::MemSource;
use pscale_exec::testgen::{Rng, json};
use pscale_exec::types::{Datum, Field, SqlType, TypeKind};

const FUNCS: [(u32, &str); 4] = [
    (3204, "json_to_record"),
    (3205, "json_to_recordset"),
    (3490, "jsonb_to_record"),
    (3491, "jsonb_to_recordset"),
];

/// A query's only value, or all that is said of its error.
const GOT: &str = r"
SET timezone = 'UTC';
CREATE FUNCTION pg_temp.got(q text) RETURNS text LANGUAGE plpgsql AS $f$
DECLARE r text; d text; s text; m text; h text; c text;
BEGIN
  EXECUTE q INTO r;
  RETURN coalesce(r, 'none');
EXCEPTION WHEN others THEN
  GET STACKED DIAGNOSTICS s = RETURNED_SQLSTATE, m = MESSAGE_TEXT,
    d = PG_EXCEPTION_DETAIL, h = PG_EXCEPTION_HINT, c = PG_EXCEPTION_CONTEXT;
  c = coalesce(substring(c from '^JSON data[^\n]*'), '');
  RETURN s || '|' || m || '|' || d || '|' || h || '|' || c;
END $f$;
";

/// The types of columns, as Postgres calls them.
fn types() -> Vec<(String, SqlType)> {
    use TypeKind as T;
    let with = |kind, typmod| SqlType { kind, typmod };
    let plain = [
        T::Bool,
        T::Int2,
        T::Int4,
        T::Int8,
        T::Float4,
        T::Float8,
        T::Numeric,
        T::Text,
        T::Varchar,
        T::Bytea,
        T::Date,
        T::Time,
        T::Timestamp,
        T::TimestampTz,
        T::Interval,
        T::Uuid,
        T::Json,
        T::Jsonb,
        T::Inet,
        T::Name,
        T::Money,
    ];
    let mut all = vec![
        ("varchar(2)".to_owned(), SqlType::varchar(2)),
        ("char(3)".into(), SqlType::bpchar(3)),
        ("numeric(4,1)".into(), SqlType::numeric(4, 1)),
        ("timestamp(0)".into(), SqlType::timestamp(0)),
        ("time(1)".into(), with(T::Time, 1)),
        ("bit(3)".into(), with(T::Bit, 3)),
        ("varbit(4)".into(), with(T::Varbit, 4)),
        // The fields are bits of the upper half, the precision is the lower.
        (
            "interval minute".into(),
            with(T::Interval, (1 << 11) << 16 | 0xFFFF),
        ),
        (
            "interval year".into(),
            with(T::Interval, (1 << 2) << 16 | 0xFFFF),
        ),
        (
            "interval minute to second(1)".into(),
            with(T::Interval, (3 << 11) << 16 | 1),
        ),
    ];
    all.extend(plain.map(|k| (k.name().to_owned(), SqlType::of(k))));
    let arrays = all.iter().filter_map(|(name, ty)| {
        let kind = ty.kind.array()?;
        Some((format!("{name}[]"), SqlType { kind, ..*ty }))
    });
    let arrays: Vec<_> = arrays.collect();
    all.extend(arrays);
    all
}

/// Documents with something of their own about them.
const FIXED: [&str; 30] = [
    "{}",
    "[]",
    " {} ",
    "\n[ ]",
    "[{}]",
    "[{}, {}]",
    "1",
    "\"\\u0000\"",
    "null",
    "[null]",
    "[1]",
    "[[]]",
    "[{\"a\": 1}, 2]",
    "[{\"a\": 1}, [2]]",
    r#"{"\u0000": 1}"#,
    r#"{"d": "\ud83d", "a": 1}"#,
    r#"[{"a": 1}, {"b": "\u0000"}]"#,
    r#"{"\u0061": 1, "b": "\u0062\"\\"}"#,
    r#"{"a": 1, "b": 2, "a": 3, "a": null}"#,
    r#"{"b": [], "a": [[]]}"#,
    r#"{"a": [[], []], "b": [1, [2]]}"#,
    r#"{"a": [[1, 2], [3, 4]], "b": [[1], [2, 3]]}"#,
    r#"{"a": [[[1, 2], [3, 4]], [[5, 6], [7, 8]]], "b": [[[1]], [2]]}"#,
    r#"{"a": [[[[[[1]]]]]], "b": [[[[[[[1]]]]]]]}"#,
    r#"{"a": [[1, 2], 3], "b": [[1, 2], null]}"#,
    r#"{"a": "{1,2}", "b": "{{1},{2}}"}"#,
    r#"{"a": "{1", "b": "abc"}"#,
    r#"{"a": ["a,b", "\"", null, "NULL", "", "é"], "b": [{"a": [1]}]}"#,
    r#"{"a": "infinity", "b": "2024-02-29 12:34:56.789"}"#,
    r#"{"a": 1e2, "b": 1.50}"#,
];

/// A value that one of the types may take.
fn value(rng: &mut Rng, depth: u32) -> String {
    const SOME: [&str; 26] = [
        "1",
        "0",
        "-7",
        "12.50",
        "70000",
        "3000000000",
        "1e2",
        "1E-1",
        "true",
        "false",
        "null",
        "null",
        "\"\"",
        "\"t\"",
        "\"12\"",
        "\" 3 \"",
        "\"abc\"",
        "\"a  \"",
        "\"\\u00e9\\n\"",
        "\"2024-02-29\"",
        "\"2024-02-29 12:34:56.5+01\"",
        "\"10:11:12\"",
        "\"1 day 2 hours\"",
        "\"{1,2}\"",
        "\"6f1c0e0a-1111-4222-8333-444455556666\"",
        "\"10.0.0.1/8\"",
    ];
    match rng.below(8) {
        0..=4 => (*rng.pick(&SOME)).into(),
        // No number of more digits than `numeric` has here.
        5 => json(rng).replace("e39", "e3"),
        _ if depth == 0 => "1".into(),
        _ => {
            // Mostly the same thing over and over, as arrays have.
            let one = value(rng, depth - 1);
            let of = |rng: &mut Rng| match rng.below(12) {
                0 => value(rng, depth - 1),
                1 => "null".into(),
                _ => one.clone(),
            };
            let all: Vec<String> = (0..rng.below(4)).map(|_| of(rng)).collect();
            format!(
                "[{}]",
                all.join(if rng.below(2) == 0 { "," } else { " , " })
            )
        }
    }
}

fn object(rng: &mut Rng) -> String {
    let mut members = Vec::new();
    for key in ["a", "b", "c", "\\u0062", "a"] {
        if rng.below(5) > 1 {
            members.push(format!("\"{key}\": {}", value(rng, 3)));
        }
    }
    format!("{{{}}}", members.join(", "))
}

/// The rows of a call, as the queries below show them.
fn rows(oid: u32, doc: &str, columns: &[(String, SqlType)], budget: usize) -> Result<String> {
    let func = SetFunc::by_oid(oid).expect("a function of rows");
    let ty = if oid < 3400 {
        SqlType::JSON
    } else {
        SqlType::JSONB
    };
    let names = common::jsons::texts(&["a", "b"].map(Some)).1;
    let own = columns.iter().zip(["a", "b"]);
    let query = Query {
        init: Vec::new(),
        root: PhysicalPlan::Expand {
            input: Box::new(PhysicalPlan::Values {
                schema: Vec::new(),
                rows: vec![Vec::new()],
            }),
            carry: Vec::new(),
            sets: vec![SetCall {
                func,
                args: vec![text(doc).cast(ty), names],
                cols: own.map(|((_, t), n)| Field::new(n, *t, true)).collect(),
            }],
            ordinality: None,
            outer: false,
            on: None,
        },
    };
    let budget = MemoryBudget::new(budget);
    let env = Env {
        budget: Some(&budget),
        ..Env::default()
    };
    let mut out = Vec::new();
    for row in run_query(&query, &budget, env, &MemSource::default())? {
        let shown = row.iter().map(|d| {
            let shown = Expr::Column(0).cast(SqlType::TEXT);
            Ok(match eval_row(&shown, std::slice::from_ref(d), &env)? {
                Datum::Text(t) => format!("={t}"),
                _ => "null".into(),
            })
        });
        out.push(shown.collect::<Result<Vec<String>>>()?.join("|"));
    }
    if out.is_empty() {
        return Ok("none".into());
    }
    Ok(out.join("\n"))
}

/// Random calls with these documents: the queries, and the answers here.
fn asked(rng: &mut Rng, docs: impl Iterator<Item = String>) -> (Vec<String>, Vec<String>) {
    let types = types();
    let (mut queries, mut ours) = (Vec::new(), Vec::new());
    for doc in docs {
        for (oid, name) in FUNCS {
            let set = name.ends_with("set");
            let doc = match rng.below(10) {
                0 => doc.clone(),
                _ if set && !doc.trim().starts_with('[') => {
                    format!("[{doc}, {},{doc}]", object(rng))
                }
                _ => doc.clone(),
            };
            let columns = [rng.pick(&types).clone(), rng.pick(&types).clone()];
            let ty = if oid < 3400 { "json" } else { "jsonb" };
            let query = format!(
                "SELECT string_agg(coalesce('=' || a::text, 'null') || '|' || \
                 coalesce('=' || b::text, 'null'), E'\\n' ORDER BY n) \
                 FROM ROWS FROM ({name}({}::{ty}) AS (a {}, b {})) WITH ORDINALITY f(a, b, n)",
                quote(&doc),
                columns[0].0,
                columns[1].0
            );
            queries.push(format!("SELECT pg_temp.got({})", quote(&query)));
            ours.push(rows(oid, &doc, &columns, 64 << 20).unwrap_or_else(|e| {
                let detail = e.detail.as_deref().unwrap_or_default();
                let hint = e.hint.as_deref().unwrap_or_default();
                let context = e.context.as_deref().unwrap_or_default();
                format!("{}|{}|{detail}|{hint}|{context}", e.state.code(), e.message)
            }));
        }
    }
    (queries, ours)
}

#[test]
fn records_are_the_recorded_rows() {
    let mut rng = Rng::new(3204);
    let mut docs: Vec<String> = (0..6).flat_map(|_| FIXED).map(Into::into).collect();
    docs.extend((0..320).map(|_| object(&mut rng)));
    let (queries, ours) = asked(&mut rng, docs.into_iter());
    recorded::check_answers("json_records", GOT, &queries, &ours);
}

/// A column of 3.4 MB that grows value by value is counted once, at 4 MiB,
/// beside the document it is read from.
#[test]
fn a_long_column_is_counted_once() {
    let long = "x".repeat(34_000);
    let record = format!("{{\"a\": \"{long}\", \"b\": 1}}");
    let doc = format!("[{}]", vec![record; 100].join(","));
    let columns = ["text", "integer"].map(|name| {
        let known = types().into_iter().find(|(n, _)| n == name);
        known.expect("one of the types")
    });
    for oid in [3205, 3491] {
        let least = (1..64).find(|mb| rows(oid, &doc, &columns, mb << 20).is_ok());
        assert_eq!(least, Some(8), "{oid}");
    }
}

/// The same for other documents, `PSCALE_FUZZ_SEEDS` of them, against a
/// Postgres that runs.
#[test]
#[ignore = "needs a Postgres 17: PSCALE_PG17"]
fn records_of_random_documents_are_as_in_postgres() {
    let conn = common::pg::conninfo().expect("PSCALE_PG17 names a Postgres 17");
    let of = |name: &str| std::env::var(name).ok().and_then(|n| n.parse().ok());
    let mut rng = Rng::new(of("PSCALE_FUZZ_FROM").unwrap_or(1));
    let docs: Vec<String> = (0..of("PSCALE_FUZZ_SEEDS").unwrap_or(1_000))
        .map(|_| object(&mut rng))
        .collect();
    let (queries, ours) = asked(&mut rng, docs.into_iter());
    let theirs = recorded::answers(&conn, GOT, &queries);
    let pairs = queries.iter().zip(ours.iter().zip(&theirs));
    // A number of more digits than `numeric` has here is refused.
    let long = |ours: &str| ours.starts_with("22003|value overflows numeric format");
    let wrong: Vec<_> = pairs.filter(|(_, (a, b))| a != b && !long(a)).collect();
    let some = &wrong[..wrong.len().min(12)];
    assert!(some.is_empty(), "{} differ: {some:#?}", wrong.len());
}
