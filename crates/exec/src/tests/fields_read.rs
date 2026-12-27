//! Queries that read some fields only of a `jsonb` document: they answer as over whole documents, and
//! what a query does not read is not looked at. The latter shows by a document whose field `z` is damaged:
//! only a query that reads it fails.

use super::fields::{doc, text};
use crate::error::SqlState;
use crate::expr::{AggExpr, AggFunc, BinaryOp, Expr, UnaryOp};
use crate::func::Func;
use crate::memory::MemoryBudget;
use crate::ops::run_query;
use crate::plan::{InitValue, PhysicalPlan, Query, SortKey, TableRef};
use crate::scalar::eval::Env;
use crate::testgen::source::MemSource;
use crate::types::{Datum, Field, SqlType};

const ROWS: i64 = 3_000;

fn table() -> TableRef {
    TableRef {
        alias: None,
        id: 1,
        name: "t".into(),
        columns: vec![
            Field::new("id", SqlType::INT8, false),
            Field::new("d", SqlType::JSONB, true),
            Field::new("e", SqlType::JSONB, true),
        ],
        primary_key: vec![0],
        short: None,
        scan: 0,
        heap: 0,
    }
}

/// Rows with nulls, arrays, strings and objects, of which the last's is damaged where `z` lies.
fn rows(damaged: bool) -> Vec<Vec<Datum>> {
    let mut rows: Vec<Vec<Datum>> = (0..ROWS)
        .map(|i| {
            let d = match i % 7 {
                0 => Datum::Null,
                1 => doc(&format!(r#"["a", {i}]"#)),
                2 => doc(r#""a""#),
                _ => doc(&format!(
                    r#"{{"a": {}, "b": {{"x": {}, "y": [1]}}, "z": "text", "rest": "{}"}}"#,
                    i % 50,
                    i % 3,
                    "-".repeat(999)
                )),
            };
            vec![Datum::Int8(i), d.clone(), d]
        })
        .collect();
    if damaged {
        let whole = doc(r#"{"a": 7, "b": {"x": 1}, "z": "text"}"#);
        let Datum::Jsonb(b) = whole else {
            unreachable!()
        };
        let mut b = b.into_vec();
        let at = b.windows(4).position(|w| w == b"text").unwrap();
        b[at] = 0xff;
        rows.last_mut().unwrap()[1] = Datum::Jsonb(b.into());
    }
    rows
}

fn source(rows: &[Vec<Datum>]) -> MemSource {
    let mut src = MemSource::new();
    src.insert(&table(), rows).unwrap();
    src
}

fn literal(value: Datum) -> Expr {
    let ty = SqlType::of(value.kind().unwrap());
    Expr::Literal { value, ty }
}

fn call(oid: u32, args: [Expr; 2]) -> Expr {
    let func = Func::by_oid(oid).unwrap();
    let args = args.into();
    Expr::Func { func, args }
}

const ARROW: u32 = 3478;
const ARROW_TEXT: u32 = 3214;
const ARROW_INDEX: u32 = 3215;
const HAS: u32 = 4047;
const CONTAINS: u32 = 4046;
const CONTAINED: u32 = 4050;

fn field(key: &str) -> Expr {
    call(ARROW_TEXT, [Expr::col(1), literal(text(key))])
}

fn scan(filter: Option<Expr>) -> PhysicalPlan {
    PhysicalPlan::SeqScan {
        table: table(),
        projection: vec![0, 1, 2],
        filter,
    }
}

fn project(input: PhysicalPlan, exprs: Vec<Expr>) -> PhysicalPlan {
    let exprs = exprs.into_iter().map(|e| (e, "x".into())).collect();
    let input = Box::new(input);
    PhysicalPlan::Project { input, exprs }
}

fn filter(input: PhysicalPlan, predicate: Expr) -> PhysicalPlan {
    let input = Box::new(input);
    PhysicalPlan::Filter { input, predicate }
}

fn sort(input: PhysicalPlan, by: Vec<Expr>) -> PhysicalPlan {
    let keys = by.into_iter().chain([Expr::col(0)]).map(SortKey::asc);
    PhysicalPlan::Sort {
        input: Box::new(input),
        keys: keys.collect(),
    }
}

fn limit(input: PhysicalPlan, rows: i64) -> PhysicalPlan {
    PhysicalPlan::Limit {
        input: Box::new(input),
        limit: Some(literal(Datum::Int8(rows))),
        offset: None,
    }
}

fn group(input: PhysicalPlan, by: Vec<Expr>, aggs: Vec<AggExpr>) -> PhysicalPlan {
    PhysicalPlan::HashAggregate {
        input: Box::new(input),
        group_by: by.into_iter().map(|e| (e, "k".into())).collect(),
        aggs: aggs.into_iter().map(|a| (a, "a".into())).collect(),
    }
}

fn is(e: Expr, s: &str) -> Expr {
    e.binary(BinaryOp::Eq, literal(text(s)))
}

/// `plan` with these rows in place of its scan, which reads whatever there is.
fn over_values(plan: &PhysicalPlan, rows: &[Vec<Datum>]) -> PhysicalPlan {
    let on = |p: &PhysicalPlan| Box::new(over_values(p, rows));
    match plan.clone() {
        PhysicalPlan::SeqScan { filter: f, .. } => {
            let schema = table().columns;
            let row = |r: &Vec<Datum>| {
                let of = r.iter().zip(&schema).map(|(d, f)| Expr::Literal {
                    value: d.clone(),
                    ty: f.ty,
                });
                of.collect()
            };
            let rows = rows.iter().map(row).collect();
            let values = PhysicalPlan::Values {
                schema: schema.clone(),
                rows,
            };
            match f {
                Some(f) => filter(values, f),
                None => values,
            }
        }
        PhysicalPlan::Project { input, exprs } => PhysicalPlan::Project {
            input: on(&input),
            exprs,
        },
        PhysicalPlan::Filter { input, predicate } => filter(*on(&input), predicate),
        PhysicalPlan::Sort { input, keys } => PhysicalPlan::Sort {
            input: on(&input),
            keys,
        },
        PhysicalPlan::Limit {
            input,
            limit,
            offset,
        } => PhysicalPlan::Limit {
            input: on(&input),
            limit,
            offset,
        },
        PhysicalPlan::HashAggregate {
            input,
            group_by,
            aggs,
        } => PhysicalPlan::HashAggregate {
            input: on(&input),
            group_by,
            aggs,
        },
        other => panic!("{other:?}"),
    }
}

/// Its answer is that over whole documents, and it reads `z`, which is damaged, or not.
fn check(name: &str, root: PhysicalPlan, reads_z: bool) {
    // A name that is computed when it is first read.
    let name_of = project(limit(scan(None), 1), vec![literal(text("a"))]);
    let init = vec![InitValue::Subquery(Box::new(name_of))];
    let params = [text("a"), Datum::Null];
    let run = |root, src: &MemSource| {
        let env = Env {
            params: &params,
            ..Env::default()
        };
        let init = init.clone();
        run_query(&Query { init, root }, &MemoryBudget::new(1 << 26), env, src)
    };
    let whole = rows(false);
    let sorted = |r: Vec<Vec<Datum>>| {
        let mut r: Vec<String> = r.iter().map(|r| format!("{r:?}")).collect();
        r.sort_unstable();
        r
    };
    let want = run(over_values(&root, &whole), &source(&whole[..1])).unwrap();
    let got = run(root.clone(), &source(&whole)).unwrap();
    assert!(!want.is_empty(), "{name}");
    assert_eq!(sorted(got), sorted(want), "{name}");
    match run(root, &source(&rows(true))) {
        Ok(_) => assert!(!reads_z, "{name} did not look at it"),
        Err(e) => {
            assert_eq!(e.state, SqlState::DataCorrupted, "{name}");
            assert!(reads_z, "{name}: {e:?}");
        }
    }
}

#[test]
fn a_query_reads_the_fields_it_names_and_no_others() {
    let param = |index| Expr::Param {
        index,
        ty: SqlType::TEXT,
    };
    let init = Expr::InitRef {
        index: 0,
        ty: SqlType::TEXT,
    };
    let of = |oid, name: Expr| call(oid, [Expr::col(1), name]);
    let part = |t| literal(doc(t));
    let one = |e: Expr| project(scan(None), vec![e]);
    let there = Expr::Unary {
        op: UnaryOp::IsNotNull,
        arg: Box::new(Expr::col(1)),
    };
    let cases = [
        ("a field", one(field("a")), false),
        ("the damaged field", one(field("z")), true),
        ("->", one(of(ARROW, literal(text("b")))), false),
        ("?", one(of(HAS, literal(text("a")))), false),
        ("@>", one(of(CONTAINS, part(r#"{"b": {"x": 1}}"#))), false),
        ("@> of none", one(of(CONTAINS, part("{}"))), false),
        ("@> an array", one(of(CONTAINS, part("[\"a\"]"))), true),
        ("@> a string", one(of(CONTAINS, part("\"a\""))), true),
        ("<@", one(of(CONTAINED, part(r#"{"a": 1}"#))), true),
        (
            "in a document",
            one(call(CONTAINS, [part("{}"), Expr::col(1)])),
            true,
        ),
        (
            "an element",
            one(of(ARROW_INDEX, literal(Datum::Int4(0)))),
            true,
        ),
        ("a parameter", one(of(ARROW_TEXT, param(1))), false),
        ("a null", one(of(ARROW_TEXT, param(2))), false),
        (
            "a value computed late",
            one(of(ARROW_TEXT, init.clone())),
            false,
        ),
        (
            "a name by the row",
            one(of(
                ARROW_TEXT,
                call(ARROW_TEXT, [Expr::col(2), literal(text("z"))]),
            )),
            true,
        ),
        ("the document", one(Expr::col(1)), true),
        (
            "another column",
            one(call(ARROW_TEXT, [Expr::col(2), literal(text("a"))])),
            false,
        ),
        ("none of it", one(Expr::col(0)), false),
        (
            "a field and the document",
            project(scan(None), vec![field("a"), Expr::col(1)]),
            true,
        ),
        (
            "two fields",
            project(scan(None), vec![field("a"), of(ARROW, literal(text("b")))]),
            false,
        ),
        (
            "a filter",
            project(scan(Some(is(field("a"), "7"))), vec![field("b")]),
            false,
        ),
        (
            "a filter that reads it",
            project(scan(Some(is(field("z"), "text"))), vec![field("a")]),
            true,
        ),
        (
            "a filter over a value computed late",
            project(scan(Some(is(of(ARROW_TEXT, init), "7"))), vec![field("b")]),
            false,
        ),
        (
            "a filter by whether there is one",
            project(scan(Some(there)), vec![field("a")]),
            false,
        ),
        (
            "a filter over the rows",
            scan(Some(is(field("a"), "8"))),
            true,
        ),
        ("the rows", scan(None), true),
        (
            "a filter apart",
            project(filter(scan(None), is(field("a"), "7")), vec![field("b")]),
            false,
        ),
        (
            "a filter apart that reads it",
            project(filter(scan(None), is(field("z"), "text")), vec![field("b")]),
            true,
        ),
        (
            "a sort",
            project(sort(scan(None), vec![field("a")]), vec![field("b")]),
            false,
        ),
        (
            "a sort by it",
            project(sort(scan(None), vec![field("z")]), vec![field("b")]),
            true,
        ),
        (
            "the first few of a sort",
            project(
                limit(sort(scan(None), vec![field("a")]), 5),
                vec![field("b")],
            ),
            false,
        ),
        (
            "a group",
            group(
                scan(None),
                vec![field("a")],
                vec![AggExpr::new(AggFunc::Max, Some(field("b")))],
            ),
            false,
        ),
        (
            "a group by it",
            group(
                scan(None),
                vec![field("z")],
                vec![AggExpr::new(AggFunc::CountStar, None)],
            ),
            true,
        ),
        (
            "an aggregate's filter",
            group(
                scan(None),
                vec![],
                vec![AggExpr {
                    filter: Some(is(field("z"), "text")),
                    ..AggExpr::new(AggFunc::Count, Some(field("a")))
                }],
            ),
            true,
        ),
        (
            "an aggregate's order",
            group(
                scan(None),
                vec![],
                vec![AggExpr {
                    order: vec![SortKey::asc(field("z")), SortKey::asc(Expr::col(0))],
                    ..AggExpr::new(AggFunc::ArrayAgg, Some(field("a")))
                }],
            ),
            true,
        ),
        (
            "an aggregate's second argument",
            group(
                scan(None),
                vec![],
                vec![AggExpr {
                    second: Some(field("z")),
                    order: vec![SortKey::asc(Expr::col(0))],
                    ..AggExpr::new(AggFunc::StringAgg, Some(field("a")))
                }],
            ),
            true,
        ),
    ];
    for (name, plan, reads_z) in cases {
        check(name, plan, reads_z);
    }
}

/// Both of the columns that a scan makes of one are read.
#[test]
fn a_column_twice_in_a_scan() {
    let twice = PhysicalPlan::SeqScan {
        table: table(),
        projection: vec![1, 1],
        filter: None,
    };
    let of = |c, key| call(ARROW_TEXT, [Expr::col(c), literal(text(key))]);
    let root = project(twice, vec![of(0, "a"), of(1, "b")]);
    let q = Query { init: vec![], root };
    let rows = vec![vec![
        Datum::Int8(1),
        doc(r#"{"a": 1, "b": 2}"#),
        Datum::Null,
    ]];
    let got = run_query(
        &q,
        &MemoryBudget::new(1 << 20),
        Env::default(),
        &source(&rows),
    );
    assert_eq!(got.unwrap(), [[text("1"), text("2")]]);
}
