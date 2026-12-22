//! `json` and `jsonb`: reading, printing, comparing, searching and casting documents, per row,
//! against Postgres (`scripts/exec-funcs-vs-pg.sh`).

use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use pscale_exec::arrays::{ArrayFunc, ArrayOp};
use pscale_exec::batch::{BATCH_ROWS, Batch, Column, Sel};
use pscale_exec::eval::{Val, eval};
use pscale_exec::expr::{BinaryOp, Expr};
use pscale_exec::scalar::eval::{Env, eval_row};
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

/// The document and its number as text, then as `jsonb`, and the document as `json`.
fn batch(env: &Env<'_>) -> Batch {
    let n = |r: usize| r * 7919 % 100_003;
    let texts = |f: &dyn Fn(usize) -> String| {
        let rows = (0..BATCH_ROWS).map(|r| Datum::Text(f(n(r)).into()));
        Column::from_datums(SqlType::TEXT, &rows.collect::<Vec<_>>()).unwrap()
    };
    let mut cols = vec![texts(&document), texts(&|n| n.to_string())];
    for (c, to) in [
        (0, TypeKind::Jsonb),
        (1, TypeKind::Jsonb),
        (0, TypeKind::Json),
    ] {
        let b = Batch::new(cols.clone(), BATCH_ROWS);
        let e = cast(Expr::Column(c), to);
        match eval(&e, &b, Sel::All(b.len), env).unwrap() {
            Val::Col(c) => cols.push(c.into_owned()),
            Val::Const(..) => unreachable!("its argument is a column"),
        }
    }
    Batch::new(cols, BATCH_ROWS)
}

fn bench(c: &mut Criterion) {
    use TypeKind::{Int4, Json, Jsonb, Text};
    let env = Env::default();
    let b = batch(&env);
    let [text, _, doc, number, json] = [0, 1, 2, 3, 4].map(Expr::Column);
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
    let path = |oid, of: &Expr, ty| Expr::Array {
        op: ArrayOp::Call(ArrayFunc::by_oid(oid).unwrap()),
        args: vec![of.clone(), steps.clone()],
        ty,
    };
    let cases = [
        ("json_in", cast(text.clone(), Json)),
        ("jsonb_in", cast(text, Jsonb)),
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
        ("jsonb_int", cast(number, Int4)),
        (
            "jsonb_get",
            get("jsonb_object_field", &doc, Jsonb, "active"),
        ),
        (
            "jsonb_get_text",
            get("jsonb_object_field_text", &doc, Jsonb, "name"),
        ),
        ("jsonb_path_text", path(3940, &doc, SqlType::TEXT)),
        ("jsonb_exists", get("jsonb_exists", &doc, Jsonb, "note")),
        ("json_get", get("json_object_field", &json, Json, "active")),
        (
            "json_get_text",
            get("json_object_field_text", &json, Json, "name"),
        ),
        ("json_path_text", path(3953, &json, SqlType::TEXT)),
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
