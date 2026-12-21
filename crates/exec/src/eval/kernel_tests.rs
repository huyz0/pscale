//! Kernels against the scalar operations they vectorize: every
//! comparison on every kind, and the LIKE matchers.

use super::{Val, eval};
use crate::batch::{Batch, Column, Sel};
use crate::expr::{BinaryOp, Expr};
use crate::scalar::eval::{Env, eval_row};
use crate::types::{Datum, Field, SqlType};

/// The LIKE kernel's matchers (exact, prefix, suffix, contains, pieces)
/// and its general path against the port of `MatchText`, on every pattern
/// over a small alphabet that has the wildcards and the escape.
#[test]
fn like_kernel_equals_match_text() {
    let words = |alphabet: &[u8], max: usize| {
        let mut all: Vec<Vec<u8>> = vec![Vec::new()];
        let mut layer: Vec<Vec<u8>> = vec![Vec::new()];
        for _ in 0..max {
            layer = layer
                .iter()
                .flat_map(|w| alphabet.iter().map(move |&c| [w.as_slice(), &[c]].concat()))
                .collect();
            all.extend(layer.iter().cloned());
        }
        all
    };
    let texts = words(b"ab", 4);
    let datums: Vec<Datum> = texts
        .iter()
        .map(|t| Datum::Text(String::from_utf8(t.clone()).unwrap().into()))
        .collect();
    let col = Column::from_datums(SqlType::TEXT, &datums).unwrap();
    let batch = Batch::new(vec![col], datums.len());
    let env = Env::default();
    for p in words(b"ab%_\\", 4) {
        let pat = String::from_utf8(p.clone()).unwrap();
        for (op, ci, neg) in [
            (BinaryOp::Like, false, false),
            (BinaryOp::NotILike, true, true),
        ] {
            let e = Expr::Column(0).binary(op, Expr::lit(Datum::Text(pat.clone().into())));
            let want: Result<Vec<bool>, _> = texts
                .iter()
                .map(|t| crate::scalar::ops::like(t, &p, ci).map(|m| m != neg))
                .collect();
            let got = eval(&e, &batch, Sel::All(batch.len), &env);
            match (want, got) {
                (Ok(w), Ok(Val::Col(c))) => {
                    for (i, w) in w.iter().enumerate() {
                        assert_eq!(c.datum(i), Datum::Bool(*w), "{:?} {op:?} {pat:?}", texts[i]);
                    }
                }
                (Err(w), Err(g)) => assert_eq!(w.state, g.state, "{pat:?}"),
                (w, g) => panic!("{pat:?}: {w:?} vs {g:?}"),
            }
        }
    }
}

/// Every comparison on every executed kind, column with column, column
/// with constant and constant with column, equals the scalar comparison.
#[test]
fn comparisons_of_every_kind_equal_the_scalar_ones() {
    let kinds: Vec<(SqlType, Vec<Datum>)> = vec![
        (
            SqlType::BOOL,
            vec![Datum::Bool(false), Datum::Bool(true), Datum::Null],
        ),
        (
            SqlType::INT2,
            vec![Datum::Int2(-1), Datum::Int2(5), Datum::Null],
        ),
        (
            SqlType::INT4,
            vec![Datum::Int4(-1), Datum::Int4(5), Datum::Null],
        ),
        (
            SqlType::INT8,
            vec![Datum::Int8(-1), Datum::Int8(5), Datum::Null],
        ),
        (
            SqlType::FLOAT8,
            vec![
                Datum::Float8(f64::NAN),
                Datum::Float8(-0.0),
                Datum::Float8(0.0),
                Datum::Null,
            ],
        ),
        (
            SqlType::NUMERIC,
            vec![
                Datum::Numeric(crate::types::Numeric::NAN),
                Datum::Numeric(crate::types::Numeric::from_i64(2)),
                Datum::Null,
            ],
        ),
        (
            SqlType::TEXT,
            vec![
                Datum::Text("a".into()),
                Datum::Text("ab".into()),
                Datum::Null,
            ],
        ),
        (
            SqlType::DATE,
            vec![Datum::Date(-1), Datum::Date(3), Datum::Null],
        ),
        (
            SqlType::TIMESTAMP,
            vec![Datum::Timestamp(-1), Datum::Timestamp(3), Datum::Null],
        ),
    ];
    let ops = [
        BinaryOp::Eq,
        BinaryOp::Ne,
        BinaryOp::Lt,
        BinaryOp::Le,
        BinaryOp::Gt,
        BinaryOp::Ge,
    ];
    for (ty, vals) in &kinds {
        // Every ordered pair of values as two columns.
        let pairs: Vec<(Datum, Datum)> = vals
            .iter()
            .flat_map(|a| vals.iter().map(move |b| (a.clone(), b.clone())))
            .collect();
        let left: Vec<Datum> = pairs.iter().map(|p| p.0.clone()).collect();
        let right: Vec<Datum> = pairs.iter().map(|p| p.1.clone()).collect();
        let n = pairs.len();
        let batch = Batch::new(
            vec![
                Column::from_datums(*ty, &left).unwrap(),
                Column::from_datums(*ty, &right).unwrap(),
            ],
            n,
        );
        let schema = [Field::new("a", *ty, true), Field::new("b", *ty, true)];
        for op in ops {
            let mut exprs = vec![Expr::col(0).binary(op, Expr::col(1))];
            for v in vals {
                let lit = Expr::Literal {
                    value: v.clone(),
                    ty: *ty,
                };
                exprs.push(Expr::col(0).binary(op, lit.clone()));
                exprs.push(lit.binary(op, Expr::col(1)));
            }
            for e in &exprs {
                assert_eq!(e.ty(&schema).unwrap(), SqlType::BOOL);
                let sel: Vec<u32> = (0..n as u32).step_by(2).collect();
                for s in [Sel::All(n), Sel::Some(&sel)] {
                    let got = eval(e, &batch, s, &Env::default())
                        .unwrap()
                        .into_column(n)
                        .unwrap();
                    s.for_each(|i| {
                        let want = eval_row(e, &batch.row(i), &Env::default()).unwrap();
                        assert_eq!(got.datum(i), want, "{ty} {e:?} row {i}");
                    });
                }
            }
        }
    }
}

#[test]
fn integer_casts_equal_the_row_evaluator() {
    let env = Env::default();
    let cols = [
        (
            SqlType::INT2,
            vec![
                Datum::Int2(i16::MIN),
                Datum::Null,
                Datum::Int2(-1),
                Datum::Int2(i16::MAX),
            ],
        ),
        (
            SqlType::INT4,
            vec![
                Datum::Int4(i32::MIN),
                Datum::Int4(7),
                Datum::Null,
                Datum::Int4(i32::MAX),
            ],
        ),
        (
            SqlType::INT8,
            vec![
                Datum::Int8(i64::MAX),
                Datum::Null,
                Datum::Int8(-3),
                Datum::Int8((1 << 53) + 1),
            ],
        ),
    ];
    for (ty, d) in &cols {
        let b = Batch::new(vec![Column::from_datums(*ty, d).unwrap()], d.len());
        for to in [SqlType::INT2, SqlType::INT4, SqlType::INT8, SqlType::FLOAT8] {
            for e in [Expr::col(0).cast(to), Expr::col(0).assign_cast(to)] {
                super::tests::compare_one(&e, &b, None, &env);
                super::tests::compare_one(&e, &b, Some(&[1, 2]), &env);
            }
        }
    }
}
