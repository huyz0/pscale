//! The vectorized evaluator against its twin, the row-at-a-time evaluator,
//! on random typed expressions over random batches with nulls (AC-62, AC-63).

use proptest::prelude::*;

use super::{Val, eval, filter};
use crate::batch::{Batch, Column, Sel};
use crate::error::SqlState;
use crate::expr::{BinaryOp, Expr, Func, UnaryOp};
use crate::scalar::eval::{Env, eval_row};
use crate::testgen::{Rng, random_batch, random_expr};
use crate::types::{Datum, Field, SqlType, TypeKind};

fn check(seed: u64) {
    let mut rng = Rng::new(seed);
    let n = 1 + rng.below(70) as usize;
    let (schema, batch) = random_batch(&mut rng, n);
    let sel: Option<Vec<u32>> = if rng.chance(2) {
        Some((0..n as u32).filter(|_| rng.chance(2)).collect())
    } else {
        None
    };
    let params = [Datum::Int4(7), Datum::Text("ab%".into())];
    let env = Env {
        params: &params,
        ..Env::default()
    };
    for _ in 0..8 {
        let ty = rng.pick(&[
            SqlType::BOOL,
            SqlType::INT4,
            SqlType::INT8,
            SqlType::FLOAT8,
            SqlType::TEXT,
            SqlType::INT2,
            SqlType::NUMERIC,
        ]);
        let e = random_expr(&mut rng, &schema, ty, 3);
        assert_eq!(e.ty(&schema).unwrap().kind, ty.kind, "{e:?}");
        compare_one(&e, &batch, sel.as_deref(), &env);
    }
}

pub(super) fn compare_one(e: &Expr, batch: &Batch, sel: Option<&[u32]>, env: &Env<'_>) {
    let rows: Vec<usize> = match sel {
        Some(s) => s.iter().map(|&i| i as usize).collect(),
        None => (0..batch.len).collect(),
    };
    let expected: Vec<Result<Datum, SqlState>> = rows
        .iter()
        .map(|&i| {
            let row: Vec<Datum> = batch.columns.iter().map(|c| c.datum(i)).collect();
            eval_row(e, &row, env).map_err(|x| x.state)
        })
        .collect();
    let s = sel.map_or(Sel::All(batch.len), Sel::Some);
    let got = eval(e, batch, s, env);
    let errors: Vec<SqlState> = expected.iter().filter_map(|r| r.clone().err()).collect();
    match got {
        Err(err) => assert!(
            errors.contains(&err.state),
            "vectorized raised {err} but the rows raise {errors:?}: {e:?}"
        ),
        Ok(v) => {
            assert!(
                errors.is_empty(),
                "rows raise {errors:?} but vectorized did not: {e:?}"
            );
            let col = match v {
                Val::Col(c) => c.into_owned(),
                Val::Const(d, _) => {
                    return assert!(
                        expected.iter().all(|x| same(x.as_ref().unwrap(), &d)),
                        "{e:?}"
                    );
                }
            };
            for (k, &i) in rows.iter().enumerate() {
                let want = expected[k].as_ref().unwrap();
                assert!(
                    same(want, &col.datum(i)),
                    "row {i}: want {want:?} got {:?}: {e:?}",
                    col.datum(i)
                );
            }
        }
    }
}

/// Equal values, NaN equal to NaN, numerics by value and scale.
fn same(a: &Datum, b: &Datum) -> bool {
    match (a, b) {
        (Datum::Float8(x), Datum::Float8(y)) if x.is_nan() => y.is_nan(),
        (Datum::Float8(x), Datum::Float8(y)) => x.to_bits() == y.to_bits(),
        (Datum::Float4(x), Datum::Float4(y)) if x.is_nan() => y.is_nan(),
        _ => a == b,
    }
}

#[test]
fn a_constant_over_no_rows_is_not_computed() {
    let batch = Batch {
        columns: vec![Column::from_datums(SqlType::INT8, &[Datum::Int8(1)]).unwrap()],
        ..Batch::empty()
    };
    let overflow = Expr::Unary {
        op: UnaryOp::Neg,
        arg: Box::new(Expr::Literal {
            value: Datum::Int8(i64::MIN),
            ty: SqlType::INT8,
        }),
    };
    let env = Env::default();
    assert!(eval(&overflow, &batch, Sel::Some(&[]), &env).is_ok());
    assert!(eval(&overflow, &batch, Sel::Some(&[0]), &env).is_err());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(400))]
    #[test]
    fn kernels_equal_the_row_evaluator(seed in any::<u64>()) {
        check(seed);
    }
}

fn int_batch(vals: &[Option<i32>]) -> Batch {
    let d: Vec<Datum> = vals
        .iter()
        .map(|v| v.map_or(Datum::Null, Datum::Int4))
        .collect();
    Batch::new(
        vec![Column::from_datums(SqlType::INT4, &d).unwrap()],
        vals.len(),
    )
}

/// `SELECT x FROM t WHERE x <> 0 AND 10 / x > 1`: Postgres evaluates the
/// division only where `x <> 0`, so no `22012`.
#[test]
fn a_false_and_arm_shields_the_next_from_errors() {
    let b = int_batch(&[Some(0), Some(5), None, Some(2)]);
    let ne0 = Expr::col(0).binary(BinaryOp::Ne, Expr::lit(Datum::Int4(0)));
    let div = Expr::lit(Datum::Int4(10)).binary(BinaryOp::Div, Expr::col(0));
    let p = Expr::And(vec![
        ne0.clone(),
        div.clone().binary(BinaryOp::Gt, Expr::lit(Datum::Int4(1))),
    ]);
    let mut out = Vec::new();
    filter(&p, &b, Sel::All(4), &Env::default(), &mut out).unwrap();
    assert_eq!(out, [1, 3]);
    // Without the guard the zero divides.
    let bare = div.binary(BinaryOp::Gt, Expr::lit(Datum::Int4(1)));
    let err = filter(&bare, &b, Sel::All(4), &Env::default(), &mut out).unwrap_err();
    assert_eq!(err.state, SqlState::DivisionByZero);
    // A row the selection excludes never raises.
    filter(&bare, &b, Sel::Some(&[1, 3]), &Env::default(), &mut out).unwrap();
    assert_eq!(out, [1, 3]);
    // Nor does a null divisor.
    filter(&bare, &b, Sel::Some(&[2]), &Env::default(), &mut out).unwrap();
    assert!(out.is_empty());
}

#[test]
fn overflow_is_22003_and_minus_one_modulo_is_zero() {
    let b = int_batch(&[Some(i32::MAX), Some(i32::MIN)]);
    let st = |e: Expr| {
        eval(&e, &b, Sel::All(2), &Env::default())
            .map(|_| ())
            .unwrap_err()
            .state
    };
    assert_eq!(
        st(Expr::col(0).binary(BinaryOp::Add, Expr::lit(Datum::Int4(1)))),
        SqlState::NumericValueOutOfRange
    );
    assert_eq!(
        st(Expr::col(0).binary(BinaryOp::Div, Expr::lit(Datum::Int4(-1)))),
        SqlState::NumericValueOutOfRange
    );
    assert_eq!(
        st(Expr::col(0).unary(UnaryOp::Neg)),
        SqlState::NumericValueOutOfRange
    );
    assert_eq!(
        st(Expr::Func {
            func: Func::named("abs", &[TypeKind::Int4]).unwrap(),
            args: vec![Expr::col(0)]
        }),
        SqlState::NumericValueOutOfRange
    );
    let m = Expr::col(0).binary(BinaryOp::Mod, Expr::lit(Datum::Int4(-1)));
    let Val::Col(c) = eval(&m, &b, Sel::All(2), &Env::default()).unwrap() else {
        panic!()
    };
    assert_eq!((c.datum(0), c.datum(1)), (Datum::Int4(0), Datum::Int4(0)));
}

#[test]
fn constants_fold_and_null_constants_propagate() {
    let b = int_batch(&[Some(1)]);
    let env = Env::default();
    let e = Expr::lit(Datum::Int4(2)).binary(BinaryOp::Mul, Expr::lit(Datum::Int4(3)));
    assert!(matches!(
        eval(&e, &b, Sel::All(1), &env).unwrap(),
        Val::Const(Datum::Int4(6), _)
    ));
    let n = Expr::col(0).binary(BinaryOp::Add, Expr::null(SqlType::INT4));
    assert!(matches!(
        eval(&n, &b, Sel::All(1), &env).unwrap(),
        Val::Const(Datum::Null, _)
    ));
    let c = Expr::null(SqlType::INT4).binary(BinaryOp::Lt, Expr::col(0));
    assert!(matches!(
        eval(&c, &b, Sel::All(1), &env).unwrap(),
        Val::Const(Datum::Null, _)
    ));
    let p = Expr::Param {
        index: 3,
        ty: SqlType::INT4,
    };
    assert_eq!(
        eval(&p, &b, Sel::All(1), &env).unwrap_err().state,
        SqlState::UndefinedParameter
    );
    let s: Vec<Field> = vec![Field::new("x", SqlType::INT4, true)];
    assert_eq!(e.ty(&s).unwrap(), SqlType::INT4);
}

/// `float8_cmp_internal`: NaN = NaN and NaN > Infinity; -0 = 0.
#[test]
fn float_comparisons_follow_postgres_order() {
    let vals = [f64::NAN, f64::INFINITY, -0.0, 0.0, 1.0];
    let col = |v: &[f64]| {
        Column::from_datums(
            SqlType::FLOAT8,
            &v.iter().map(|&x| Datum::Float8(x)).collect::<Vec<_>>(),
        )
        .unwrap()
    };
    // Every pair, column against column and column against constant.
    let (mut xs, mut ys) = (vec![], vec![]);
    for &x in &vals {
        for &y in &vals {
            xs.push(x);
            ys.push(y);
        }
    }
    let n = xs.len();
    let b = Batch::new(vec![col(&xs), col(&ys)], n);
    for op in [
        BinaryOp::Eq,
        BinaryOp::Ne,
        BinaryOp::Lt,
        BinaryOp::Le,
        BinaryOp::Gt,
        BinaryOp::Ge,
    ] {
        let want: Vec<bool> = (0..n)
            .map(|i| crate::scalar::ops::compare(op, crate::types::float8_cmp(xs[i], ys[i])))
            .collect();
        let Val::Col(c) = eval(
            &Expr::col(0).binary(op, Expr::col(1)),
            &b,
            Sel::All(n),
            &Env::default(),
        )
        .unwrap() else {
            panic!()
        };
        let got: Vec<bool> = (0..n).map(|i| c.datum(i) == Datum::Bool(true)).collect();
        assert_eq!(got, want, "{op:?} column-column");
        for &y in &vals {
            let e = Expr::col(0).binary(op, Expr::lit(Datum::Float8(y)));
            let Val::Col(c) = eval(&e, &b, Sel::All(n), &Env::default()).unwrap() else {
                panic!()
            };
            for (i, &x) in xs.iter().enumerate().take(n) {
                let w = crate::scalar::ops::compare(op, crate::types::float8_cmp(x, y));
                assert_eq!(
                    c.datum(i),
                    Datum::Bool(w),
                    "{op:?} {} vs constant {y}",
                    xs[i]
                );
            }
        }
    }
    assert!(crate::types::float8_cmp(f64::NAN, f64::NAN).is_eq());
}

/// Folding (`eval_const_expressions`) and IN-list lowering
/// (`transformAExprIn`) keep every row's answer: where the original
/// expression answers a row, the folded one answers the same. Folding may
/// only add errors, raised at plan time by a constant part, as Postgres's
/// planner does.
#[test]
fn folding_and_lowering_keep_answers() {
    let mut folded_some = 0;
    for seed in 0..400 {
        let mut rng = Rng::new(seed);
        let n = 1 + rng.below(20) as usize;
        let (schema, batch) = random_batch(&mut rng, n);
        let ty = rng.pick(&[
            SqlType::BOOL,
            SqlType::INT4,
            SqlType::FLOAT8,
            SqlType::TEXT,
            SqlType::NUMERIC,
        ]);
        let e = random_expr(&mut rng, &schema, ty, 3);
        let lowered = e.lower_in_lists();
        let Ok(folded) = lowered.fold(&schema) else {
            continue;
        };
        if folded != e {
            folded_some += 1;
        }
        assert_eq!(folded.ty(&schema).unwrap().kind, ty.kind, "{e:?}");
        for i in 0..n {
            let row = batch.row(i);
            let env = Env::default();
            // Compared as text, where NaN equals NaN.
            let show = |d: Datum| {
                let mut s = String::new();
                crate::scalar::ops::to_text(&d, env.style, &mut s);
                (d.is_null(), s)
            };
            if let Ok(v) = eval_row(&e, &row, &env) {
                let v = show(v);
                assert_eq!(
                    eval_row(&lowered, &row, &env).ok().map(show),
                    Some(v.clone()),
                    "lowered {e:?}"
                );
                assert_eq!(
                    eval_row(&folded, &row, &env).ok().map(show),
                    Some(v),
                    "folded {e:?} as {folded:?}"
                );
            }
        }
    }
    assert!(
        folded_some > 100,
        "only {folded_some} expressions changed by folding"
    );
}

/// `filter` keeps exactly the selected rows where the row evaluator says
/// true, for random predicates, with and without a selection.
#[test]
fn filter_keeps_the_true_rows() {
    for seed in 0..300 {
        let mut rng = Rng::new(seed);
        let n = 1 + rng.below(40) as usize;
        let (schema, batch) = random_batch(&mut rng, n);
        let e = random_expr(&mut rng, &schema, SqlType::BOOL, 3);
        let sel: Vec<u32> = (0..n as u32).filter(|_| rng.chance(2)).collect();
        for s in [Sel::All(n), Sel::Some(&sel)] {
            let mut out = vec![99];
            let got = filter(&e, &batch, s, &Env::default(), &mut out);
            let mut want = Vec::new();
            let mut err = false;
            s.for_each(|i| match eval_row(&e, &batch.row(i), &Env::default()) {
                Ok(Datum::Bool(true)) => want.push(i as u32),
                Ok(_) => {}
                Err(_) => err = true,
            });
            match got {
                Ok(()) => {
                    assert!(!err, "{e:?}");
                    assert_eq!(out, want, "{e:?}");
                }
                Err(_) => assert!(err, "{e:?}"),
            }
        }
    }
}

/// Text to date and timestamp casts, and back, against the row evaluator:
/// valid and invalid values, nulls, selections, every `DateStyle` order.
#[test]
fn date_and_timestamp_casts_equal_the_row_evaluator() {
    use crate::scalar::datetime::{DateOrder, DateOutput, DateStyle};
    let texts = [
        Some("1999-01-08"),
        None,
        Some("1/8/1999 04:05:06.789"),
        Some("08 Jan 1999 PST"),
        Some("2000-02-29 23:59:59.999999"),
    ];
    let bad = [Some("1999-01-08"), Some("garbage"), None];
    let col = |v: &[Option<&str>]| {
        let d: Vec<Datum> = v
            .iter()
            .map(|s| s.map_or(Datum::Null, |s| Datum::Text(s.into())))
            .collect();
        Batch::new(
            vec![Column::from_datums(SqlType::TEXT, &d).unwrap()],
            v.len(),
        )
    };
    let targets = [SqlType::DATE, SqlType::TIMESTAMP, SqlType::timestamp(2)];
    for output in [
        DateOutput::Iso,
        DateOutput::Postgres,
        DateOutput::Sql,
        DateOutput::German,
    ] {
        for order in [DateOrder::Mdy, DateOrder::Dmy, DateOrder::Ymd] {
            let env = Env {
                style: &DateStyle { output, order }.into(),
                ..Env::default()
            };
            for to in targets {
                let e = Expr::col(0).cast(to);
                for b in [col(&texts), col(&bad)] {
                    compare_one(&e, &b, None, &env);
                    compare_one(&e, &b, Some(&[0, 2]), &env);
                }
                let back = Expr::col(0).cast(to).cast(SqlType::TEXT);
                compare_one(&back, &col(&texts[..3]), None, &env);
            }
        }
    }
    // A cast the vectorized kernel does not own falls through to the rows.
    compare_one(
        &Expr::col(0).cast(SqlType::INT4),
        &col(&[Some("12"), None]),
        None,
        &Env::default(),
    );
}

/// `varchar(n)` casts and assignments against the row evaluator: a row
/// outside the selection never raises.
#[test]
fn varchar_casts_equal_the_row_evaluator() {
    let col = |ty: SqlType, v: &[Option<&str>]| {
        let d: Vec<Datum> = v
            .iter()
            .map(|s| s.map_or(Datum::Null, |s| Datum::Text(s.into())))
            .collect();
        Batch::new(vec![Column::from_datums(ty, &d).unwrap()], v.len())
    };
    let fits = [Some("ab  "), None, Some("é"), Some("éé "), Some("")];
    let long = [Some("ab"), Some("abc"), None, Some("éé  x")];
    let env = Env::default();
    for ty in [SqlType::TEXT, SqlType::varchar(5)] {
        for to in [
            SqlType::varchar(2),
            SqlType::varchar(1),
            SqlType::varchar(8),
        ] {
            for e in [Expr::col(0).cast(to), Expr::col(0).assign_cast(to)] {
                for b in [col(ty, &fits), col(ty, &long)] {
                    compare_one(&e, &b, None, &env);
                    compare_one(&e, &b, Some(&[0, 2]), &env);
                }
            }
        }
    }
    // A selection that skips the long row raises nothing.
    let b = col(SqlType::TEXT, &long);
    let e = Expr::col(0).assign_cast(SqlType::varchar(2));
    assert!(eval(&e, &b, Sel::Some(&[0, 2]), &env).is_ok());
    let err = eval(&e, &b, Sel::All(4), &env).unwrap_err();
    assert_eq!(err.state, SqlState::StringDataRightTruncation);
    // Other inputs take the row path.
    compare_one(
        &Expr::col(0).assign_cast(SqlType::varchar(2)),
        &int_batch(&[Some(1), Some(123), None]),
        Some(&[0, 2]),
        &env,
    );
}

/// `LIKE` with a pattern of literal pieces (no wildcard at all, or several
/// `%`): the piece finder against the row evaluator, on texts where a
/// piece repeats and overlaps.
#[test]
fn like_pieces_equal_the_row_evaluator() {
    let texts = [
        "abc", "abcabc", "ab", "xabyabz", "aab", "abab", "ababab", "", "c", "abxab",
    ];
    let d: Vec<Datum> = texts.iter().map(|s| Datum::Text((*s).into())).collect();
    let b = Batch::new(
        vec![Column::from_datums(SqlType::TEXT, &d).unwrap()],
        d.len(),
    );
    let env = Env::default();
    for p in [
        "abc", "ab", "", "a%b%c", "%ab%ab%", "ab%ab", "%b%", "a%%c", "%abab%",
    ] {
        for op in [BinaryOp::Like, BinaryOp::NotLike, BinaryOp::ILike] {
            let e = Expr::col(0).binary(op, Expr::lit(Datum::Text(p.into())));
            compare_one(&e, &b, None, &env);
        }
    }
}
