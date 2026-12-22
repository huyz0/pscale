//! Arrays: building, taking apart, searching and printing them, per row, against Postgres
//! (`scripts/exec-funcs-vs-pg.sh`).

use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use pscale_exec::arrays::{ArrayFunc, ArrayOp, Bounds, Test};
use pscale_exec::batch::{BATCH_ROWS, Batch, Column, Sel};
use pscale_exec::eval::{Val, eval};
use pscale_exec::expr::{BinaryOp, Expr};
use pscale_exec::scalar::eval::{Env, eval_row};
use pscale_exec::types::{Datum, SqlType, TypeKind};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<std::alloc::System> = &INSTRUMENTED_SYSTEM;

const INTS: SqlType = SqlType::of(TypeKind::Int4.array().unwrap());
const TEXTS: SqlType = SqlType::of(TypeKind::Text.array().unwrap());

fn int(v: i32) -> Expr {
    Expr::lit(Datum::Int4(v))
}

fn text(s: &str) -> Expr {
    Expr::lit(Datum::Text(s.into()))
}

fn array(op: ArrayOp, args: Vec<Expr>, ty: SqlType) -> Expr {
    Expr::Array { op, args, ty }
}

/// The function `oid` of `pg_proc`.
fn f(oid: u32, args: Vec<Expr>, ty: SqlType) -> Expr {
    array(ArrayOp::Call(ArrayFunc::by_oid(oid).unwrap()), args, ty)
}

fn build(args: Vec<Expr>, ty: SqlType) -> Expr {
    array(ArrayOp::Build { nested: false }, args, ty)
}

/// `x = ANY (a)`.
fn any(x: Expr, a: Expr) -> Expr {
    let test = Test::Op(BinaryOp::Eq);
    array(ArrayOp::Any { test, all: false }, vec![x, a], SqlType::BOOL)
}

/// An array as the constant that the planner folds it to.
fn constant(items: Vec<Expr>, ty: SqlType) -> Expr {
    let v = eval_row(&build(items, ty), &[], &Env::default()).unwrap();
    Expr::Literal { value: v, ty }
}

/// `i`, `t`, `array[i, i % 7, i % 1000, 5]`, its text, and `array[t, 'x', t]`, as the script's
/// table has them.
fn batch(env: &Env<'_>) -> Batch {
    let n = |r: usize| (r * 7919 % 100_003) as i32;
    let column = |kind, f: &dyn Fn(i32) -> Datum| {
        let rows: Vec<Datum> = (0..BATCH_ROWS).map(|r| f(n(r))).collect();
        Column::from_datums(SqlType::of(kind), &rows).unwrap()
    };
    let mut cols = vec![
        column(TypeKind::Int4, &Datum::Int4),
        column(TypeKind::Text, &|n| Datum::Text(format!("name_{n}").into())),
        column(TypeKind::Int4, &|n| Datum::Int4(n % 7)),
        column(TypeKind::Int4, &|n| Datum::Int4(n % 1000)),
    ];
    let col = Expr::Column;
    let made = [
        build(vec![col(0), col(2), col(3), int(5)], INTS),
        Expr::Cast {
            arg: Box::new(col(4)),
            to: SqlType::TEXT,
        },
        build(vec![col(1), text("x"), col(1)], TEXTS),
    ];
    for e in made {
        let b = Batch::new(cols.clone(), BATCH_ROWS);
        match eval(&e, &b, Sel::All(b.len), env).unwrap() {
            Val::Col(c) => cols.push(c.into_owned()),
            Val::Const(..) => unreachable!("its argument is a column"),
        }
    }
    Batch::new(cols, BATCH_ROWS)
}

fn bench(c: &mut Criterion) {
    let env = Env::default();
    let b = batch(&env);
    let (i, t, ia, iat, ta) = (0, 1, 4, 5, 6);
    let col = Expr::Column;
    let of = SqlType::of;
    let ints = |n: i32| constant((0..n).map(|k| int(k * 3)).collect(), INTS);
    let names: Vec<Expr> = (0..20).map(|k| text(&format!("name_{}", k * 31))).collect();
    let cast = |c, to| Expr::Cast {
        arg: Box::new(col(c)),
        to,
    };
    let part = vec![Bounds {
        lower: true,
        upper: true,
    }];
    let int4 = || of(TypeKind::Int4);
    let cases = [
        ("any_3", any(col(i), ints(3))),
        ("any_100", any(col(i), ints(100))),
        ("any_10000", any(col(i), ints(10_000))),
        ("any_names", any(col(t), constant(names, TEXTS))),
        ("any_column", any(int(5), col(ia))),
        (
            "subscript",
            array(ArrayOp::Element, vec![col(ia), int(2)], int4()),
        ),
        (
            "subscript_text",
            array(ArrayOp::Element, vec![col(ta), int(3)], SqlType::TEXT),
        ),
        (
            "slice",
            array(
                ArrayOp::Slice(part.into()),
                vec![col(ia), int(2), int(3)],
                INTS,
            ),
        ),
        ("build", build(vec![col(i), col(i)], INTS)),
        ("array_length", f(2176, vec![col(ia), int(1)], int4())),
        ("append", f(378, vec![col(ia), col(i)], INTS)),
        ("array_cat", f(383, vec![col(ia), col(ia)], INTS)),
        (
            "contains",
            f(
                2748,
                vec![col(ia), constant(vec![int(5), int(7)], INTS)],
                SqlType::BOOL,
            ),
        ),
        ("array_position", f(3277, vec![col(ia), int(5)], int4())),
        ("array_remove", f(3167, vec![col(ia), int(5)], INTS)),
        ("to_string", f(395, vec![col(ia), text(",")], SqlType::TEXT)),
        ("string_to", f(394, vec![col(iat), text(",")], TEXTS)),
        ("array_out", cast(ia, SqlType::TEXT)),
        ("array_in", cast(iat, INTS)),
        ("array_eq", col(ia).binary(BinaryOp::Eq, col(ia))),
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
