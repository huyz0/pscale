//! The selection kernels against the general path they shortcut: a
//! boolean column from `eval`, then the rows where it is true and valid.

use super::select::try_select;
use super::{Val, eval};
use crate::batch::{Batch, Sel, Values};
use crate::expr::{BinaryOp, Expr};
use crate::scalar::eval::Env;
use crate::testgen::{Rng, random_batch, value};
use crate::types::{Datum, SqlType, TypeKind};

const OPS: [BinaryOp; 6] = [
    BinaryOp::Eq,
    BinaryOp::Ne,
    BinaryOp::Lt,
    BinaryOp::Le,
    BinaryOp::Gt,
    BinaryOp::Ge,
];

/// The rows of `sel` where `e` is true, by the general path.
fn general(e: &Expr, b: &Batch, sel: Sel<'_>) -> Vec<u32> {
    let mut out = Vec::new();
    match eval(e, b, sel, &Env::default()).unwrap() {
        Val::Const(Datum::Bool(true), _) => sel.for_each(|i| out.push(i as u32)),
        Val::Const(..) => {}
        Val::Col(c) => {
            let Values::Bool(v) = &c.values else {
                unreachable!()
            };
            sel.for_each(|i| {
                if v[i] == 1 && c.is_valid(i) {
                    out.push(i as u32);
                }
            });
        }
    }
    out
}

/// A `column op literal` (or flipped) over a column of `b`.
fn compare(rng: &mut Rng, b: &Batch) -> Expr {
    let i = rng.below(b.columns.len() as u64) as usize;
    let ty = b.columns[i].ty;
    let lit = Expr::Literal {
        value: value(rng, ty.kind),
        ty: SqlType::of(ty.kind),
    };
    let op = rng.pick(&OPS);
    if rng.chance(2) {
        Expr::col(i).binary(op, lit)
    } else {
        lit.binary(op, Expr::col(i))
    }
}

#[test]
fn selection_kernels_equal_the_general_path() {
    let mut taken = 0;
    for seed in 0..3_000 {
        let mut rng = Rng::new(seed);
        let n = 1 + rng.below(300) as usize;
        let (_, b) = random_batch(&mut rng, n);
        let e = match rng.below(3) {
            0 => compare(&mut rng, &b),
            _ => Expr::And(
                (0..2 + rng.below(3))
                    .map(|_| compare(&mut rng, &b))
                    .collect(),
            ),
        };
        let some: Vec<u32> = (0..n as u32).filter(|_| rng.chance(2)).collect();
        for sel in [Sel::All(n), Sel::Some(&some)] {
            let mut got = vec![99];
            if try_select(&e, &b, sel, &mut got) {
                taken += 1;
                assert_eq!(got, general(&e, &b, sel), "seed {seed}: {e:?}");
            } else {
                assert_eq!(got, vec![99], "a refused shape leaves the output alone");
            }
        }
    }
    assert!(taken > 1_000, "the kernels took only {taken} cases");
}

#[test]
fn shapes_the_kernels_refuse() {
    let mut rng = Rng::new(1);
    let (schema, b) = random_batch(&mut rng, 10);
    let col = |k: TypeKind| schema.iter().position(|f| f.ty.kind == k).unwrap();
    let f = col(TypeKind::Float8);
    let lit = |d: Datum, ty| Expr::Literal { value: d, ty };
    let refused = [
        // A NaN constant: the general float order handles it.
        Expr::col(f).binary(BinaryOp::Lt, lit(Datum::Float8(f64::NAN), SqlType::FLOAT8)),
        // Text, numeric and boolean columns.
        Expr::col(col(TypeKind::Text))
            .binary(BinaryOp::Eq, lit(Datum::Text("a".into()), SqlType::TEXT)),
        Expr::col(col(TypeKind::Bool)).binary(BinaryOp::Eq, lit(Datum::Bool(true), SqlType::BOOL)),
        // A null constant, two columns, a non-comparison, `IS DISTINCT FROM`.
        Expr::col(f).binary(BinaryOp::Lt, Expr::null(SqlType::FLOAT8)),
        Expr::col(f).binary(BinaryOp::Lt, Expr::col(f)),
        Expr::col(f).binary(BinaryOp::Add, lit(Datum::Float8(1.0), SqlType::FLOAT8)),
        Expr::col(f).binary(
            BinaryOp::IsDistinctFrom,
            lit(Datum::Float8(1.0), SqlType::FLOAT8),
        ),
        // An empty AND (true), an AND with one arm the kernels refuse, and
        // one past eight arms.
        Expr::And(vec![]),
        Expr::And(vec![
            Expr::col(f).binary(BinaryOp::Lt, lit(Datum::Float8(1.0), SqlType::FLOAT8)),
            Expr::col(f).binary(BinaryOp::Lt, Expr::col(f)),
        ]),
        Expr::And(vec![
            Expr::col(f).binary(
                BinaryOp::Lt,
                lit(Datum::Float8(1.0), SqlType::FLOAT8)
            );
            9
        ]),
    ];
    for e in &refused {
        let mut out = Vec::new();
        assert!(!try_select(e, &b, Sel::All(10), &mut out), "{e:?}");
    }
}
