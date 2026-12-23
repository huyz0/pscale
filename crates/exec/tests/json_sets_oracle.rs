//! The members of `json` and `jsonb` documents as rows, against what
//! Postgres 17 gave: `json_each`, `json_array_elements`, `json_object_keys`
//! and their kin.

mod common;

use common::jsons::{document, quote, text};
use common::recorded;
use pscale_exec::Result;
use pscale_exec::expr::Expr;
use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::run_query;
use pscale_exec::plan::{PhysicalPlan, Query, SetCall};
use pscale_exec::scalar::eval::{Env, eval_row};
use pscale_exec::sets::{Members, Part, SetFunc};
use pscale_exec::testgen::Rng;
use pscale_exec::testgen::source::MemSource;
use pscale_exec::types::{Datum, Field, SqlType};

/// Every such function, by its OID.
const FUNCS: [(u32, &str); 10] = [
    (3958, "json_each"),
    (3959, "json_each_text"),
    (3208, "jsonb_each"),
    (3932, "jsonb_each_text"),
    (3955, "json_array_elements"),
    (3969, "json_array_elements_text"),
    (3219, "jsonb_array_elements"),
    (3465, "jsonb_array_elements_text"),
    (3957, "json_object_keys"),
    (3931, "jsonb_object_keys"),
];

/// Documents with something of their own about them.
const FIXED: [&str; 30] = [
    "{}",
    "[]",
    " {} ",
    "\n[ ]",
    "1",
    " \"a\\u00e9\" ",
    "null",
    "true",
    r#""\ud800""#,
    r#""\u0000""#,
    r#"["\ud800"]"#,
    r#"[1, {"a": "\u0000"}]"#,
    r#"{"\u0000": 1}"#,
    r#"{"a": {"b": "\ud83d"}}"#,
    r#"{"\ud83d\ude00": "\ud83d\ude00"}"#,
    r#"{"a\"b": "c\\", "\\": "\"", "": ""}"#,
    r#"["\\\"", "a,b", "[", "}", "\/", "\b\f\n\r\t"]"#,
    r#"{"a,b": "c:d", "x:y" : [":", ","], "{": "]"}"#,
    "[1,-1.50,1e3 , 1E-2,0.0,-0,123456789012345678901234567890]",
    "[ 1 , [ 2 , 3 ] , { \"a\" : [ ] } ]",
    "[null,\"null\",[null],{\"null\":null}]",
    "{\"null\":null,\"b\":\"null\"}",
    "{\"b\":1,\"a\":2,\"b\":3,\"aa\":4,\"b\":null}",
    "{\"\":[],\" \":{},\"é\":\"日本\"}",
    "[[],{},[[]],[{}]]",
    "[true,false]",
    "\t[\t1\t]\t",
    "{\"a\"\n:\n1\n,\n\"b\"\n:\n2\n}",
    "[1",
    "{\"a\" 1}",
];

fn members(oid: u32) -> (SetFunc, Members) {
    match SetFunc::by_oid(oid) {
        Some(func @ SetFunc::Members(m)) => (func, m),
        other => panic!("{oid} is {other:?}"),
    }
}

/// The rows of a call, as the queries below show them.
fn rows((func, m): (SetFunc, Members), doc: &str) -> Result<String> {
    let ty = if m.binary {
        SqlType::JSONB
    } else {
        SqlType::JSON
    };
    let own = match m.part {
        Part::Keys => &[("key", SqlType::TEXT)][..],
        _ => func.columns(),
    };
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
                args: vec![text(doc).cast(ty)],
                cols: own.iter().map(|(n, t)| Field::new(*n, *t, true)).collect(),
            }],
            ordinality: None,
            outer: false,
            on: None,
        },
    };
    let budget = MemoryBudget::new(64 << 20);
    let env = Env::default();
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
        return Ok(r"\N".into());
    }
    Ok(out.join("\n"))
}

fn asked(docs: &[String]) -> (Vec<String>, Vec<String>) {
    let (mut queries, mut ours) = (Vec::new(), Vec::new());
    for doc in docs {
        for (oid, name) in FUNCS {
            let func = members(oid);
            let ty = if func.1.binary { "jsonb" } else { "json" };
            let (names, shown) = match func.1.part {
                Part::Pairs => (
                    "k, v",
                    "coalesce('=' || k, 'null') || '|' || coalesce('=' || v::text, 'null')",
                ),
                _ => ("v", "coalesce('=' || v::text, 'null')"),
            };
            queries.push(format!(
                "SELECT string_agg({shown}, E'\\n' ORDER BY n) FROM {name}({}::{ty}) \
                 WITH ORDINALITY f({names}, n)",
                quote(doc)
            ));
            ours.push(
                rows(func, doc)
                    .unwrap_or_else(|e| format!("ERROR {} {}", e.state.code(), e.message)),
            );
        }
    }
    (queries, ours)
}

#[test]
fn members_are_the_recorded_rows() {
    let mut rng = Rng::new(3958);
    let mut docs: Vec<String> = FIXED.iter().map(|d| (*d).into()).collect();
    docs.extend((0..170).map(|_| document(&mut rng)));
    let (queries, ours) = asked(&docs);
    recorded::check_answers("json_sets", "", &queries, &ours);
}

/// What `jsonb_path_query` gives for each of these rows, each with its place.
fn found(rows: &[(String, &str)]) -> Result<String> {
    let func = SetFunc::by_oid(4006).expect("jsonb_path_query");
    let field = |name, ty| Field::new(name, ty, true);
    let values = rows.iter().zip(1i64..).map(|((doc, path), n)| {
        let (doc, path) = (text(doc).cast(SqlType::JSONB), text(path));
        vec![Expr::lit(Datum::Int8(n)), doc, path.cast(SqlType::JSONPATH)]
    });
    let vars = text("{}").cast(SqlType::JSONB);
    let query = Query {
        init: Vec::new(),
        root: PhysicalPlan::Expand {
            input: Box::new(PhysicalPlan::Values {
                schema: vec![
                    field("n", SqlType::INT8),
                    field("d", SqlType::JSONB),
                    field("p", SqlType::JSONPATH),
                ],
                rows: values.collect(),
            }),
            carry: vec![0],
            sets: vec![SetCall {
                func,
                args: vec![
                    Expr::Column(1),
                    Expr::Column(2),
                    vars,
                    Expr::lit(Datum::Bool(true)),
                ],
                cols: vec![field("v", SqlType::JSONB)],
            }],
            ordinality: None,
            outer: false,
            on: None,
        },
    };
    let budget = MemoryBudget::new(64 << 20);
    let env = Env::default();
    let mut out = Vec::new();
    for row in run_query(&query, &budget, env, &MemSource::default())? {
        let shown = |i: usize| {
            let shown = Expr::Column(i).cast(SqlType::TEXT);
            Ok(match eval_row(&shown, &row, &env)? {
                Datum::Text(t) => t.to_string(),
                _ => "null".into(),
            })
        };
        out.push(format!("{}={}", shown(0)?, shown(1)?));
    }
    Ok(out.join(" "))
}

/// The paths of a column are each row's own, and what they find is given
/// batch by batch.
#[test]
fn paths_of_a_column_give_the_recorded_rows() {
    let many: Vec<String> = (0..2_500).map(|i| (i % 7).to_string()).collect();
    let rows = [
        ("[1, -2]".to_owned(), "$[*].abs()"),
        ("[3, 4, \"a\"]".into(), "$[*].abs()"),
        ("[1, -2]".into(), "$[*].type()"),
        ("{\"a\": [5, 6]}".into(), "$.a[*]"),
        ("[1, -2]".into(), "$[*].abs()"),
        ("[\"2024-02-03\", \"2023-01-02\"]".into(), "$[*].datetime()"),
        ("[]".into(), "$[*]"),
        (format!("[{}]", many.join(",")), "$[*]"),
        ("[9]".into(), "$[*]"),
    ];
    let values = rows.iter().zip(1..).map(|((doc, path), n)| {
        let (doc, path) = (quote(doc), quote(path));
        format!("({n}, {doc}::jsonb, {path}::jsonpath)")
    });
    let query = format!(
        "SELECT string_agg(n || '=' || v::text, ' ' ORDER BY n, o) FROM (VALUES {}) t(n, d, p), \
         jsonb_path_query(d, p, '{{}}', true) WITH ORDINALITY f(v, o)",
        values.collect::<Vec<_>>().join(", ")
    );
    let ours = found(&rows).expect("rows");
    recorded::check_answers("jsonpath_sets", "", &[query], &[ours]);
}

/// The same for other documents, `PSCALE_FUZZ_SEEDS` of them, against a
/// Postgres that runs.
#[test]
#[ignore = "needs a Postgres 17: PSCALE_PG17"]
fn members_of_random_documents_are_as_in_postgres() {
    let conn = common::pg::conninfo().expect("PSCALE_PG17 names a Postgres 17");
    let of = |name: &str| std::env::var(name).ok().and_then(|n| n.parse().ok());
    let mut rng = Rng::new(of("PSCALE_FUZZ_FROM").unwrap_or(1));
    let n = of("PSCALE_FUZZ_SEEDS").unwrap_or(1_000);
    let docs: Vec<String> = (0..n).map(|_| document(&mut rng)).collect();
    let (queries, ours) = asked(&docs);
    let theirs = recorded::answers(&conn, "", &queries);
    for ((q, a), b) in queries.iter().zip(&ours).zip(&theirs) {
        assert_eq!(a, b, "{q}");
    }
}
