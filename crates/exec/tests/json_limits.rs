//! Documents of some size are refused for what they take, not for more.

mod common;

use common::jsons::{got, got_in, text};
use pscale_exec::arrays::{ArrayFunc, ArrayOp};
use pscale_exec::batch::{Batch, Column, Sel};
use pscale_exec::eval::eval;
use pscale_exec::expr::{Expr, Func};
use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::run_query;
use pscale_exec::plan::{PhysicalPlan, Query, SetCall};
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::ops::cast;
use pscale_exec::sets::SetFunc;
use pscale_exec::testgen::source::MemSource;
use pscale_exec::types::{Datum, Field, SqlType};

fn value(text: &str, ty: SqlType) -> Datum {
    cast(&Datum::Text(text.into()), ty, &Env::default()).expect("a value")
}

fn literal(text: &str, ty: SqlType) -> Expr {
    let value = value(text, ty);
    Expr::Literal { value, ty }
}

fn array(oid: u32, args: Vec<Expr>) -> Expr {
    let op = ArrayOp::Call(ArrayFunc::by_oid(oid).expect("a function"));
    let ty = SqlType::JSONB;
    Expr::Array { op, args, ty }
}

fn path(steps: &[&str]) -> Expr {
    let steps: Vec<Option<&str>> = steps.iter().copied().map(Some).collect();
    common::jsons::texts(&steps).1
}

/// `doc[path] = new`.
fn assign(doc: &str, steps: &[&str], new: &str) -> Expr {
    Expr::Array {
        op: ArrayOp::SetJson { numbered: false },
        args: vec![
            literal(doc, SqlType::JSONB),
            path(steps),
            literal(new, SqlType::JSONB),
        ],
        ty: SqlType::JSONB,
    }
}

/// Room is asked for the parts together, not for one times the other.
#[test]
fn long_parts_are_put_together() {
    let long = |c: &str, n: usize| c.repeat(n);
    let quoted = |c: &str, n: usize| format!("\"{}\"", c.repeat(n));
    let pairs: Vec<String> = (0..4_000).map(|i| format!("text {i:05}")).collect();
    let pairs: Vec<&str> = pairs.iter().map(String::as_str).collect();
    let made = got(&array(3263, vec![path(&pairs)]));
    assert!(made.starts_with("={\"text 00000\": \"text 00001\""));
    assert!(made.len() > 4_000 * 10);

    let set = |doc: &str, key: &str, new: &str| {
        let on = Expr::lit(Datum::Bool(true));
        let (doc, new) = (literal(doc, SqlType::JSONB), literal(new, SqlType::JSONB));
        got(&array(3305, vec![doc, path(&[key]), new, on]))
    };
    let doc = format!("{{\"a\": {}}}", quoted("a", 1 << 20));
    let done = set(&doc, "b", &quoted("b", 1 << 10));
    assert!(
        done == format!(
            "={}, \"b\": {}}}",
            &doc[..doc.len() - 1],
            quoted("b", 1 << 10)
        )
    );
    let done = set("{}", &long("k", 30_000), &quoted("b", 40_000));
    assert!(done == format!("={{{}: {}}}", quoted("k", 30_000), quoted("b", 40_000)));

    let doc = format!("[{}]", quoted("a", 40_000));
    let done = got(&assign(&doc, &["1"], &quoted("b", 40_000)));
    assert!(done == format!("=[{}, {}]", quoted("a", 40_000), quoted("b", 40_000)));
}

/// A key that is a number is not a place with nulls before it.
#[test]
fn a_key_of_an_object_makes_no_nulls() {
    let done = got(&assign("{}", &["99999999"], "1"));
    assert_eq!(done, "={\"99999999\": 1}");
}

/// What a path makes of a value is counted once, and for its row alone.
#[test]
fn values_of_a_path_are_counted_for_their_row() {
    let digits = "7".repeat(10_000);
    let key = "k".repeat(10_000);
    let query = Func::by_oid(4007).expect("jsonb_path_query_array");
    let more = [literal("{}", SqlType::JSONB), Expr::lit(Datum::Bool(false))];
    let cases = [
        (format!("[{digits}]"), "$[0].string()"),
        (format!("{{\"{key}\": 1}}"), "$.keyvalue().value"),
    ];
    for (doc, path) in cases {
        let budget = MemoryBudget::new(512 << 10);
        let env = Env {
            budget: Some(&budget),
            ..Env::default()
        };
        let path = literal(path, SqlType::JSONPATH);
        let one = [literal(&doc, SqlType::JSONB), path.clone()];
        let args = one.into_iter().chain(more.clone()).collect();
        let one = got_in(&Expr::Func { func: query, args }, &env);
        assert!(one.starts_with("=["), "{}", &one[..60]);

        let rows = vec![value(&doc, SqlType::JSONB); 100];
        let budget = MemoryBudget::new(512 << 10);
        let env = Env {
            budget: Some(&budget),
            ..Env::default()
        };
        let rows = Column::from_datums(SqlType::JSONB, &rows).expect("a column");
        let args = [Expr::Column(0), path].into_iter().chain(more.clone());
        let call = Expr::Func {
            func: Func::by_oid(4005).expect("jsonb_path_exists"),
            args: args.collect(),
        };
        let batch = Batch::new(vec![rows], 100);
        let done = eval(&call, &batch, Sel::All(100), &env);
        assert!(done.is_ok(), "{:?}", done.err());
    }
}

/// A long string that is taken out of a document takes its own room.
#[test]
fn a_long_value_is_counted_once() {
    let doc = format!("[\"{}\"]", "x".repeat(4 << 20));
    let doc = literal(&doc, SqlType::JSONB);
    let first = Expr::Func {
        func: Func::by_oid(3215).expect("jsonb_array_element"),
        args: vec![doc.clone(), Expr::lit(Datum::Int4(0))],
    };
    let found = Expr::Func {
        func: Func::by_oid(4008).expect("jsonb_path_query_first"),
        args: vec![
            doc,
            literal("$[0]", SqlType::JSONPATH),
            literal("{}", SqlType::JSONB),
            Expr::lit(Datum::Bool(false)),
        ],
    };
    for call in [first, found] {
        let budget = MemoryBudget::new(24 << 20);
        let env = Env {
            budget: Some(&budget),
            ..Env::default()
        };
        let done = got_in(&call, &env);
        assert_eq!(done.len(), (4 << 20) + 3, "{}", &done[..60]);
    }
}

/// The last of many subscripts is followed in place, not one inside another.
#[test]
fn many_subscripts_are_not_deep() {
    let path = format!("${}", "[0]".repeat(13_000));
    let call = Expr::Func {
        func: Func::by_oid(4007).expect("jsonb_path_query_array"),
        args: vec![
            literal("1", SqlType::JSONB),
            literal(&path, SqlType::JSONPATH),
            literal("{}", SqlType::JSONB),
            Expr::lit(Datum::Bool(false)),
        ],
    };
    assert_eq!(got(&call), "=[1]");
}

/// Two functions side by side stay so over several batches.
#[test]
fn elements_stay_beside_another_set() {
    const ROWS: usize = 5_000;
    let list: Vec<String> = (1..=ROWS).map(|i| i.to_string()).collect();
    let list = format!("[{}]", list.join(","));
    for (oid, ty) in [(3219, SqlType::JSONB), (3955, SqlType::JSON)] {
        let set = |oid: u32, args: Vec<Expr>, ty| SetCall {
            func: SetFunc::by_oid(oid).expect("a set"),
            args,
            cols: vec![Field::new("v", ty, true)],
        };
        let numbers = [1, ROWS as i32].map(|n| Expr::lit(Datum::Int4(n)));
        let query = Query {
            init: Vec::new(),
            root: PhysicalPlan::Expand {
                input: Box::new(PhysicalPlan::Values {
                    schema: Vec::new(),
                    rows: vec![Vec::new()],
                }),
                carry: Vec::new(),
                sets: vec![
                    set(oid, vec![text(&list).cast(ty)], ty),
                    set(1067, numbers.to_vec(), SqlType::INT4),
                ],
                ordinality: None,
                outer: false,
                on: None,
            },
        };
        let budget = MemoryBudget::new(64 << 20);
        let rows = run_query(&query, &budget, Env::default(), &MemSource::default());
        let rows = rows.expect("rows");
        assert_eq!(rows.len(), ROWS);
        for (row, i) in rows.iter().zip(1..) {
            assert_eq!(row[1], Datum::Int4(i));
            assert_eq!(row[0], value(&i.to_string(), ty));
        }
    }
}
