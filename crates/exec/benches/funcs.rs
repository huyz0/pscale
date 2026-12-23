//! Functions of the table over a batch: one or more of each kind of
//! kernel, with the allocations each may make.

use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use pscale_exec::batch::{BATCH_ROWS, Batch, Column, Sel};
use pscale_exec::eval::eval;
use pscale_exec::expr::{BinaryOp, Expr};
use pscale_exec::scalar::eval::Env;
use pscale_exec::testgen::call;
use pscale_exec::types::{Datum, Numeric, SqlType, TypeKind};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<std::alloc::System> = &INSTRUMENTED_SYSTEM;

/// `i int4, f float8, n numeric, t text, b bytea, w text` of row `i`, the rows of
/// `create table fb as select` in `scripts/exec-funcs-vs-pg.sh`.
fn batch() -> Batch {
    let mut cols = [const { Vec::new() }; 6];
    for i in 0..BATCH_ROWS as i64 {
        let words = format!("Row {} of the TABLE, {}", i * 7919 % 100_003, i % 97);
        cols[0].push(Datum::Int4((i * 7919 % 100_003) as i32));
        cols[1].push(Datum::Float8((i * 7919 % 100_003) as f64 / 64.0));
        cols[2].push(Datum::Numeric(Numeric {
            mantissa: (i * 7919 % 100_003).into(),
            scale: 2,
        }));
        cols[3].push(Datum::Text(words.as_str().into()));
        cols[4].push(Datum::Bytea(words.as_bytes().into()));
        let name = format!("name_{}", i * 7919 % 100_003);
        cols[5].push(Datum::Text(name.as_str().into()));
    }
    let types = [
        SqlType::INT4,
        SqlType::FLOAT8,
        SqlType::NUMERIC,
        SqlType::TEXT,
        SqlType::BYTEA,
        SqlType::TEXT,
    ];
    let cols = cols.iter().zip(types);
    let cols = cols.map(|(d, ty)| Column::from_datums(ty, d).unwrap());
    Batch::new(cols.collect(), BATCH_ROWS)
}

/// `||`, and `CASE` and its kin, over the same rows.
fn choices() -> Vec<(&'static str, Expr)> {
    let [i, f, t, w] = [0, 1, 3, 5].map(Expr::Column);
    let int = |v| Expr::lit(Datum::Int4(v));
    let text = |s: &str| Expr::lit(Datum::Text(s.into()));
    let small = i.clone().binary(BinaryOp::Lt, int(50_000));
    let either = |then: &Expr, otherwise: &Expr| Expr::Case {
        operand: None,
        whens: vec![(small.clone(), then.clone())],
        otherwise: Some(Box::new(otherwise.clone())),
    };
    let names = ["a", "b", "c"].iter().zip(0..);
    let greatest = |args| Expr::Extreme {
        greatest: true,
        args,
    };
    vec![
        ("case_int", either(&i, &int(0))),
        ("case_text", either(&t, &w)),
        (
            "case_of",
            Expr::Case {
                operand: Some(Box::new(i.clone().binary(BinaryOp::Mod, int(4)))),
                whens: names.map(|(s, n)| (int(n), text(s))).collect(),
                otherwise: Some(Box::new(text("d"))),
            },
        ),
        (
            "coalesce",
            Expr::Coalesce(vec![
                Expr::NullIf {
                    left: Box::new(i.clone()),
                    right: Box::new(int(5)),
                },
                int(0),
            ]),
        ),
        ("greatest", greatest(vec![i, int(50_000)])),
        (
            "greatest_float",
            greatest(vec![f, Expr::lit(Datum::Float8(500.0))]),
        ),
        ("join_text", t.clone().binary(BinaryOp::Concat, text("k"))),
        ("join_texts", w.clone().binary(BinaryOp::Concat, t.clone())),
        ("greatest_text", greatest(vec![t, w])),
    ]
}

fn bench(c: &mut Criterion) {
    use BinaryOp::{Add, Div, Mul};
    use TypeKind::{Bytea, Float8, Int4, Numeric as Num, Text};
    let b = batch();
    let env = Env::default();
    let [i, f, n, t, y, w] = [0, 1, 2, 3, 4, 5].map(Expr::Column);
    let int = |v| Expr::lit(Datum::Int4(v));
    let text = |s: &str| Expr::lit(Datum::Text(s.into()));
    let num = |mantissa, scale| Expr::lit(Datum::Numeric(Numeric { mantissa, scale }));
    let with = |e: Expr, op, mantissa, scale| e.binary(op, num(mantissa, scale));
    let cases: Vec<(&str, &[TypeKind], Vec<Expr>)> = vec![
        ("abs", &[Int4], vec![i.clone()]),
        ("sqrt", &[Float8], vec![f.clone()]),
        ("floor", &[Float8], vec![f.clone()]),
        (
            "exp",
            &[Float8],
            vec![f.clone().binary(Div, Expr::lit(Datum::Float8(1e4)))],
        ),
        ("round", &[Num, Int4], vec![n.clone(), int(1)]),
        ("numeric_sqrt", &[Num], vec![n.clone()]),
        ("numeric_exp", &[Num], vec![with(n.clone(), Mul, 1, 2)]),
        ("numeric_ln", &[Num], vec![with(n.clone(), Add, 1, 0)]),
        (
            "numeric_log",
            &[Num, Num],
            vec![num(2, 0), with(n.clone(), Add, 1, 0)],
        ),
        (
            "numeric_power",
            &[Num, Num],
            vec![with(n.clone(), Add, 1, 0), num(15, 1)],
        ),
        ("numeric_cube", &[Num, Num], vec![n, num(3, 0)]),
        (
            "erf",
            &[Float8],
            vec![f.clone().binary(Div, Expr::lit(Datum::Float8(1e3)))],
        ),
        ("to_hex", &[Int4], vec![i.clone()]),
        ("lower", &[Text], vec![t.clone()]),
        ("length", &[Text], vec![t.clone()]),
        (
            "substr",
            &[Text, Int4, Int4],
            vec![t.clone(), int(5), int(6)],
        ),
        ("left", &[Text, Int4], vec![t.clone(), int(8)]),
        ("btrim", &[Text], vec![t.clone()]),
        ("strpos", &[Text, Text], vec![t.clone(), text("TABLE")]),
        (
            "replace",
            &[Text, Text, Text],
            vec![t.clone(), text("the"), text("a")],
        ),
        (
            "split_part",
            &[Text, Text, Int4],
            vec![t.clone(), text(" "), int(3)],
        ),
        ("lpad", &[Text, Int4], vec![t.clone(), int(40)]),
        ("reverse", &[Text], vec![t.clone()]),
        (
            "translate",
            &[Text, Text, Text],
            vec![t.clone(), text("abc"), text("xyz")],
        ),
        (
            "translate_case",
            &[Text, Text, Text],
            vec![
                t.clone(),
                text("abcdefghijklmnopqrstuvwxyz"),
                text("ABCDEFGHIJKLMNOPQRSTUVWXYZ"),
            ],
        ),
        ("concat", &[Text, Int4], vec![t.clone(), i.clone()]),
        (
            "format",
            &[Text, Text, Int4],
            vec![text("%s-%s"), t.clone(), i.clone()],
        ),
        (
            "format_ident",
            &[Text, Text, Int4],
            vec![text("%I=%L"), w.clone(), i],
        ),
        ("quote_ident", &[Text], vec![w]),
        ("md5", &[Text], vec![t]),
        ("sha256", &[Bytea], vec![y.clone()]),
        ("encode", &[Bytea, Text], vec![y, text("base64")]),
    ];
    let calls = cases.into_iter().map(|(name, kinds, args)| {
        let function = match name {
            "format_ident" => "format",
            "translate_case" => "translate",
            "numeric_cube" => "power",
            name => name.trim_start_matches("numeric_"),
        };
        (name, call(function, kinds, args))
    });
    let mut g = c.benchmark_group("funcs");
    g.throughput(Throughput::Elements(b.len as u64));
    for (name, e) in calls.chain(choices()) {
        let mut run = || {
            black_box(eval(&e, &b, Sel::All(b.len), &env).unwrap());
        };
        let region = Region::new(GLOBAL);
        (0..100).for_each(|_| run());
        let per = region.change().allocations as f64 / 100.0;
        // The arguments, the result, and its text as it grows.
        assert!(per <= 24.0, "{name} allocated {per} times per batch");
        g.bench_function(name, |bn| bn.iter(&mut run));
    }
    g.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
