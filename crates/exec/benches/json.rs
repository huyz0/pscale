//! `json` and `jsonb`: reading, printing, comparing, searching, changing and casting documents, per
//! row, against Postgres (`scripts/exec-funcs-vs-pg.sh`).

use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use pscale_exec::arrays::{ArrayFunc, ArrayOp};
use pscale_exec::batch::{BATCH_ROWS, Batch, Column, Sel};
use pscale_exec::eval::{Val, eval};
use pscale_exec::expr::{BinaryOp, Expr, Func};
use pscale_exec::scalar::eval::{Env, Patterns, eval_row};
use pscale_exec::testgen::call;
use pscale_exec::types::{Datum, SqlType, TypeKind};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<std::alloc::System> = &INSTRUMENTED_SYSTEM;

const JSONB: SqlType = SqlType::of(TypeKind::Jsonb);

fn cast(arg: Expr, to: TypeKind) -> Expr {
    Expr::Cast {
        arg: Box::new(arg),
        to: SqlType::of(to),
    }
}

/// The document of a row as text, as the script's table has it.
fn document(n: usize) -> String {
    format!(
        "{{\"id\": {n}, \"name\": \"name_{n}\", \"price\": {}.{:02}, \"active\": true, \
         \"tags\": [\"red\", \"tag_{}\", \"x\"], \"address\": {{\"city\": \"Springfield\", \
         \"zip\": \"{n}\", \"geo\": [12.5, {}]}}, \"note\": null}}",
        n / 100,
        n % 100,
        n % 7,
        n % 180
    )
}

/// A path of the row, as the script's table has it.
fn path(n: usize) -> String {
    format!("$.items[*] ? (@.id == {n} && @.name starts with \"name\").price")
}

/// The document, its number and names as text, a path too; then the first two as `jsonb`, the
/// document as `json`, the names as a `text[]` and the path as a `jsonpath`;
/// a time as a string of `jsonb`.
fn batch(env: &Env<'_>) -> Batch {
    let n = |r: usize| r * 7919 % 100_003;
    let texts = |f: &dyn Fn(usize) -> String| {
        let rows = (0..BATCH_ROWS).map(|r| Datum::Text(f(n(r)).into()));
        Column::from_datums(SqlType::TEXT, &rows.collect::<Vec<_>>()).unwrap()
    };
    let mut cols = vec![
        texts(&document),
        texts(&|n| n.to_string()),
        texts(&|n| format!("{{name_{n},x,name_{n}}}")),
        texts(&path),
    ];
    for (c, to) in [
        (0, TypeKind::Jsonb),
        (1, TypeKind::Jsonb),
        (0, TypeKind::Json),
        (2, TypeKind::Text.array().unwrap()),
        (3, TypeKind::JsonPath),
    ] {
        let b = Batch::new(cols.clone(), BATCH_ROWS);
        let e = cast(Expr::Column(c), to);
        match eval(&e, &b, Sel::All(b.len), env).unwrap() {
            Val::Col(c) => cols.push(c.into_owned()),
            Val::Const(..) => unreachable!("its argument is a column"),
        }
    }
    let times = (0..BATCH_ROWS).map(|r| {
        let micros = n(r) as i64 * 7_654_321_987 + 2;
        Expr::Array {
            op: ArrayOp::Call(ArrayFunc::by_oid(3787).unwrap()),
            args: vec![Expr::lit(Datum::Timestamp(micros))],
            ty: JSONB,
        }
    });
    let times: Vec<Datum> = times.map(|e| eval_row(&e, &[], env).unwrap()).collect();
    cols.push(Column::from_datums(JSONB, &times).unwrap());
    Batch::new(cols, BATCH_ROWS)
}

fn bench(c: &mut Criterion) {
    use TypeKind::{Int4, Json, JsonPath, Jsonb, Text};
    let patterns = Patterns::new(None);
    let env = Env {
        patterns: Some(&patterns),
        ..Env::default()
    };
    let b = batch(&env);
    let [doc_text, text, path_text, doc] = [0, 2, 3, 4].map(Expr::Column);
    let [number, json, names, paths] = [5, 6, 7, 8].map(Expr::Column);
    let constant = |s: &str| {
        let e = cast(Expr::lit(Datum::Text(s.into())), Jsonb);
        Expr::Literal {
            value: eval_row(&e, &[], &env).unwrap(),
            ty: JSONB,
        }
    };
    let contains = |s| {
        call(
            "jsonb_contains",
            &[Jsonb, Jsonb],
            vec![doc.clone(), constant(s)],
        )
    };
    let get = |name: &str, of: &Expr, kind, key: &str| {
        let key = Expr::lit(Datum::Text(key.into()));
        call(name, &[kind, Text], vec![of.clone(), key])
    };
    // `{address,geo,1}`
    let steps = ["address", "geo", "1"].map(|s| Expr::lit(Datum::Text(s.into())));
    let texts = Expr::Array {
        op: ArrayOp::Build { nested: false },
        args: steps.to_vec(),
        ty: SqlType::of(Text.array().unwrap()),
    };
    let steps = Expr::Literal {
        value: eval_row(&texts, &[], &env).unwrap(),
        ty: SqlType::of(Text.array().unwrap()),
    };
    let arrays = |oid, args, ty| Expr::Array {
        op: ArrayOp::Call(ArrayFunc::by_oid(oid).unwrap()),
        args,
        ty,
    };
    let path = |oid, of: &Expr, ty| arrays(oid, vec![of.clone(), steps.clone()], ty);
    let put = |oid, new| {
        let flag = Expr::lit(Datum::Bool(true));
        let args = vec![doc.clone(), steps.clone(), constant(new), flag];
        arrays(oid, args, JSONB)
    };
    // A function of `jsonpath`, with no variables and errors raised.
    let search_in = |of: &Expr, oid, path: &str| {
        let path = cast(Expr::lit(Datum::Text(path.into())), JsonPath);
        let path = Expr::Literal {
            value: eval_row(&path, &[], &env).unwrap(),
            ty: SqlType::JSONPATH,
        };
        let more = [constant("{}"), Expr::lit(Datum::Bool(false))];
        let all = [of.clone(), path].into_iter().chain(more);
        let func = Func::by_oid(oid).unwrap();
        // The operators have two arguments.
        let args = all.take(if matches!(oid, 4010 | 4011) { 2 } else { 4 });
        Expr::Func {
            func,
            args: args.collect(),
        }
    };
    let search = |oid, path: &str| search_in(&doc, oid, path);
    let timed = |oid, path: &str| search_in(&Expr::Column(9), oid, path);
    let json_type = SqlType::of(Json);
    // A number, a text, a truth and a list of texts.
    let given = |keys: bool| -> Vec<Expr> {
        let each = [
            ("id", number.clone().cast(SqlType::INT4)),
            ("name", text.clone()),
            ("active", Expr::lit(Datum::Bool(true))),
            ("tags", names.clone()),
        ];
        let pair = |(k, v): (&str, Expr)| {
            let key = keys.then(|| Expr::lit(Datum::Text(k.into())));
            key.into_iter().chain([v])
        };
        each.into_iter().flat_map(pair).collect()
    };
    let cases = [
        ("json_in", cast(doc_text.clone(), Json)),
        ("jsonb_in", cast(doc_text, Jsonb)),
        ("jsonb_out", cast(doc.clone(), Text)),
        ("jsonb_eq", doc.clone().binary(BinaryOp::Eq, doc.clone())),
        (
            "jsonb_lt",
            doc.clone().binary(BinaryOp::Lt, constant("{\"id\": 5}")),
        ),
        ("jsonb_contains", contains("{\"tags\": [\"tag_5\"]}")),
        (
            "jsonb_contains_deep",
            contains("{\"active\": true, \"address\": {\"geo\": [12.5]}}"),
        ),
        ("jsonb_int", cast(number.clone(), Int4)),
        (
            "jsonb_get",
            get("jsonb_object_field", &doc, Jsonb, "active"),
        ),
        (
            "jsonb_get_text",
            get("jsonb_object_field_text", &doc, Jsonb, "name"),
        ),
        ("jsonb_path_text", path(3940, &doc, SqlType::TEXT)),
        ("jsonb_subscript", path(3217, &doc, JSONB)),
        ("jsonb_exists", get("jsonb_exists", &doc, Jsonb, "note")),
        ("json_get", get("json_object_field", &json, Json, "active")),
        (
            "json_get_text",
            get("json_object_field_text", &json, Json, "name"),
        ),
        ("json_path_text", path(3953, &json, SqlType::TEXT)),
        (
            "jsonb_concat",
            call(
                "jsonb_concat",
                &[Jsonb, Jsonb],
                vec![
                    doc.clone(),
                    constant("{\"active\": false, \"extra\": [1, 2]}"),
                ],
            ),
        ),
        ("jsonb_delete", get("jsonb_delete", &doc, Jsonb, "address")),
        ("jsonb_delete_path", path(3304, &doc, JSONB)),
        ("jsonb_set", put(3305, "7")),
        ("jsonb_insert", put(3579, "7")),
        (
            "jsonb_strip_nulls",
            call("jsonb_strip_nulls", &[Jsonb], vec![doc.clone()]),
        ),
        (
            "json_strip_nulls",
            call("json_strip_nulls", &[Json], vec![json.clone()]),
        ),
        (
            "json_object",
            arrays(3203, vec![names.clone(), names.clone()], json_type),
        ),
        (
            "jsonb_object",
            arrays(3264, vec![names.clone(), names.clone()], JSONB),
        ),
        ("json_build_object", arrays(3200, given(true), json_type)),
        ("jsonb_build_object", arrays(3273, given(true), JSONB)),
        ("json_build_array", arrays(3198, given(false), json_type)),
        ("jsonb_build_array", arrays(3271, given(false), JSONB)),
        ("to_json", arrays(3176, vec![names.clone()], json_type)),
        ("to_jsonb", arrays(3787, vec![names.clone()], JSONB)),
        ("jsonpath_in", cast(path_text, JsonPath)),
        ("jsonpath_out", cast(paths, Text)),
        (
            "jsonb_path_opr",
            search(4010, "$.tags[*] ? (@ == \"tag_5\")"),
        ),
        ("jsonb_path_match", search(4011, "$.price > 500")),
        (
            "jsonb_path_exists",
            search(4005, "$.address.geo[1] ? (@ > 90 && @ < 170)"),
        ),
        (
            "jsonb_path_like",
            search(4005, "$.name ? (@ like_regex \"_9+[0-4]\")"),
        ),
        (
            "jsonb_path_deep",
            search(4005, "$.** ? (@ == \"Springfield\")"),
        ),
        (
            "jsonb_path_first",
            search(4008, "$.address.geo[*] ? (@ > 100)"),
        ),
        ("jsonb_path_array", search(4007, "$.address.geo[1] * 2")),
        (
            "jsonb_path_before",
            timed(4005, "$ ? (@.datetime() < \"2012-07-01\".datetime())"),
        ),
        ("jsonb_path_time", timed(4008, "$.datetime()")),
        (
            "jsonb_path_form",
            timed(4008, "$.datetime(\"yyyy-mm-dd\\\"T\\\"HH24:MI:SS.US\")"),
        ),
    ];
    let mut g = c.benchmark_group("funcs");
    g.throughput(Throughput::Elements(BATCH_ROWS as u64));
    for (name, e) in &cases {
        let run = || black_box(eval(e, &b, Sel::All(b.len), &env).unwrap());
        // The columns and what they grow by, whatever the rows.
        let region = Region::new(GLOBAL);
        (0..10).for_each(|_| drop(run()));
        let per = region.change().allocations as f64 / 10.0;
        assert!(per <= 32.0, "{name} allocated {per} times per batch");
        g.bench_function(*name, |x| x.iter(run));
    }
    g.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
