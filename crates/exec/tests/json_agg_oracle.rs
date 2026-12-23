//! `json_agg`, `json_object_agg` and their kin over the rows of one group,
//! against what Postgres 17 gave (AC-201).

mod common;

use common::jsons::{GOT, quote};
use common::recorded;
use pscale_exec::Result;
use pscale_exec::expr::{AggExpr, AggFunc, Expr};
use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::run_query;
use pscale_exec::plan::{PhysicalPlan, Query};
use pscale_exec::scalar::eval::{Env, eval_row};
use pscale_exec::testgen::Rng;
use pscale_exec::testgen::source::MemSource;
use pscale_exec::types::{Datum, Field, SqlType, TypeKind};

const FUNCS: [&str; 12] = [
    "json_agg",
    "json_agg_strict",
    "jsonb_agg",
    "jsonb_agg_strict",
    "json_object_agg",
    "json_object_agg_strict",
    "json_object_agg_unique",
    "json_object_agg_unique_strict",
    "jsonb_object_agg",
    "jsonb_object_agg_strict",
    "jsonb_object_agg_unique",
    "jsonb_object_agg_unique_strict",
];

const INTS: SqlType = match TypeKind::Int4.array() {
    Some(kind) => SqlType::of(kind),
    None => SqlType::JSON,
};

/// Types of values and some of each.
const VALUES: [(&str, SqlType, &[&str]); 12] = [
    ("boolean", SqlType::BOOL, &["t", "f"]),
    ("smallint", SqlType::INT2, &["0", "-7", "31000"]),
    ("integer", SqlType::INT4, &["1", "-2147483648", "12"]),
    ("bigint", SqlType::INT8, &["9223372036854775807", "5"]),
    ("double precision", SqlType::FLOAT8, &["1.5", "NaN", "-0"]),
    ("numeric", SqlType::NUMERIC, &["1.50", "1e20", "-0.001"]),
    ("text", SqlType::TEXT, &["", "a", "b", "c", "a\"b\\\n", "é"]),
    ("date", SqlType::DATE, &["2024-02-29", "infinity"]),
    (
        "uuid",
        SqlType::UUID,
        &["a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11"],
    ),
    ("json", SqlType::JSON, &["{\"a\" : 1}", "[1, 2]", " null"]),
    (
        "jsonb",
        SqlType::JSONB,
        &["{\"a\" : 1}", "[1, 2]", " null", "7"],
    ),
    ("integer[]", INTS, &["{1,2}", "{}", "{{1},{NULL}}"]),
];

/// A row's part: a text of the type or null.
type Part = Option<&'static str>;

fn literal(part: Part, name: &str) -> String {
    part.map_or("null".to_owned(), quote) + "::" + name
}

/// What the aggregate gives of these rows here.
fn ours(name: &str, types: [SqlType; 2], rows: &[[Part; 2]], budget: usize) -> Result<String> {
    let budget = MemoryBudget::new(budget);
    let env = Env {
        budget: Some(&budget),
        ..Env::default()
    };
    let part = |part: Part, ty| match part {
        Some(t) => Expr::lit(Datum::Text(t.into())).cast(ty),
        None => Expr::null(ty),
    };
    let func = AggFunc::named(name).expect("an aggregate");
    let object = name.contains("object");
    let mut agg = AggExpr::new(func, Some(Expr::col(usize::from(!object))));
    agg.second = object.then(|| Expr::col(1));
    let query = Query {
        init: Vec::new(),
        root: PhysicalPlan::HashAggregate {
            input: Box::new(PhysicalPlan::Values {
                schema: vec![
                    Field::new("k", types[0], true),
                    Field::new("v", types[1], true),
                ],
                rows: rows
                    .iter()
                    .map(|[k, v]| vec![part(*k, types[0]), part(*v, types[1])])
                    .collect(),
            }),
            group_by: Vec::new(),
            aggs: vec![(agg, "j".into())],
        },
    };
    let row = run_query(&query, &budget, env, &MemSource::default())?.remove(0);
    let shown = Expr::Column(0).cast(SqlType::TEXT);
    Ok(match eval_row(&shown, &row, &env)? {
        Datum::Text(t) => format!("={t}"),
        _ => "null".into(),
    })
}

#[test]
fn groups_become_the_recorded_documents() {
    let mut rng = Rng::new(3175);
    let (mut queries, mut here) = (Vec::new(), Vec::new());
    for _ in 0..90 {
        for name in FUNCS {
            // Keys are mostly texts and mostly there: every other is an error.
            let key = match rng.below(4) {
                0 => rng.pick(&VALUES),
                _ => VALUES[6],
            };
            let value = rng.pick(&VALUES);
            // Of 40 rows the first are read ahead of the others.
            let n = match rng.below(12) {
                0 => 40,
                n => 1 + n % 5,
            };
            let (none, few) = (rng.below(3) == 0, rng.below(2) == 0);
            let rows: Vec<[Part; 2]> = (0..n)
                .map(|_| {
                    let k = (!none || rng.below(8) > 0).then(|| rng.pick(key.2));
                    let v = (few || rng.below(3) > 0).then(|| rng.pick(value.2));
                    [k, v]
                })
                .collect();
            let list: Vec<String> = rows
                .iter()
                .map(|[k, v]| format!("({}, {})", literal(*k, key.0), literal(*v, value.0)))
                .collect();
            let args = if name.contains("object") { "k, v" } else { "v" };
            let query = format!(
                "(SELECT {name}({args}) FROM (VALUES {}) t(k, v))",
                list.join(", ")
            );
            queries.push(format!("SELECT pg_temp.got({})", quote(&query)));
            here.push(
                ours(name, [key.1, value.1], &rows, 64 << 20).unwrap_or_else(|e| {
                    let detail = e.detail.as_deref().unwrap_or_default();
                    format!("{}|{}|{detail}", e.state.code(), e.message)
                }),
            );
        }
    }
    recorded::check_answers("json_agg", GOT, &queries, &here);
}

/// Numbers that are equal are one key, however they are written: some of these
/// have more digits than 128 bits.
#[test]
fn equal_numbers_are_one_group() {
    let zeros = "0".repeat(40);
    let numbers = [
        "5000000000",
        "-7",
        "1.5",
        "-0.00025",
        "0",
        "12345678901234567890123456789012345678",
        "-99999999999999999999999999999999999999",
        "0.12345678901234567890123456789012345678",
        "1e37",
    ];
    let mut rows = Vec::new();
    for number in numbers {
        let plain = match number {
            "1e37" => format!("1{}", "0".repeat(37)),
            _ => number.to_owned(),
        };
        let long = match plain.contains('.') {
            true => format!("{plain}{zeros}"),
            false => format!("{plain}.{zeros}"),
        };
        for text in [number, &plain, &long] {
            rows.push(vec![text_as(text), text_as(&format!("[{text}]"))]);
        }
    }
    let field = |name| Field::new(name, SqlType::JSONB, true);
    for column in 0..2 {
        let query = Query {
            init: Vec::new(),
            root: PhysicalPlan::HashAggregate {
                input: Box::new(PhysicalPlan::Values {
                    schema: vec![field("n"), field("list")],
                    rows: rows.clone(),
                }),
                group_by: vec![(Expr::Column(column), "n".into())],
                aggs: vec![(AggExpr::new(AggFunc::CountStar, None), "c".into())],
            },
        };
        let budget = MemoryBudget::new(64 << 20);
        let groups = run_query(&query, &budget, Env::default(), &MemSource::default());
        let groups = groups.expect("groups");
        let counts: Vec<_> = groups.iter().map(|g| g[1].clone()).collect();
        assert_eq!(counts, vec![Datum::Int8(3); numbers.len()], "{groups:?}");
    }
}

fn text_as(json: &str) -> Expr {
    Expr::lit(Datum::Text(json.into())).cast(SqlType::JSONB)
}

/// The keys of an object that has none twice are kept beside it, and counted:
/// it takes more than one that may have them twice, of which the first 256 kB
/// of any buffer are not counted.
#[test]
fn unique_keys_are_counted() {
    let keys: Vec<String> = (0..40_000).map(|i| format!("a key {i}")).collect();
    let keys = keys.leak();
    let rows: Vec<[Part; 2]> = keys.iter().map(|k| [Some(k.as_str()), None]).collect();
    let least = |name| {
        let types = [SqlType::TEXT, SqlType::INT4];
        (1..256).find(|n| ours(name, types, &rows, n << 18).is_ok())
    };
    let (any, unique) = (least("json_object_agg"), least("json_object_agg_unique"));
    // Their text and 24 bytes for each, to the next power of two: 2 MiB.
    assert_eq!(any.zip(unique).map(|(a, b)| b - a), Some(8));
}
