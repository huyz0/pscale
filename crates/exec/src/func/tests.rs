//! Every function's kernel against its call on one row, and what tests on
//! recorded answers do not reach: selections, constants, memory.

use std::borrow::Cow;

use proptest::prelude::*;

use super::Func;
use crate::batch::{Batch, Column, Sel};
use crate::error::{ExecError, SqlState};
use crate::eval::{Val, eval};
use crate::expr::Expr;
use crate::memory::MemoryBudget;
use crate::scalar::eval::{Env, eval_row};
use crate::testgen::{Rng, call};
use crate::types::{Datum, Numeric, SqlType, TypeKind};

/// A value a function may be given; seldom one that takes much memory.
fn value(kind: TypeKind, rng: &mut Rng) -> Datum {
    if rng.chance(8) {
        return Datum::Null;
    }
    let small = rng.below(12) as i32 - 3;
    let words = [
        "", "a", "ab", "é", "日本", "hex", "base64", "00ff", "\\0061", " x ", "YQ==",
    ];
    let word = || rng.clone().pick(&words);
    match kind {
        TypeKind::Int2 => Datum::Int2(small as i16),
        TypeKind::Int4 => Datum::Int4(small),
        TypeKind::Int8 => Datum::Int8(small.into()),
        TypeKind::Float4 => Datum::Float4(small as f32 / 4.0),
        TypeKind::Float8 => Datum::Float8(f64::from(small) / 4.0),
        TypeKind::Numeric => Datum::Numeric(rng.pick(&[
            Numeric {
                mantissa: small.into(),
                scale: 1,
            },
            Numeric::from_i64(small.into()),
            Numeric::NAN,
        ])),
        TypeKind::Text => Datum::Text(word().into()),
        TypeKind::Bpchar => Datum::Bpchar(word().into()),
        TypeKind::Bytea => Datum::Bytea(word().as_bytes().into()),
        other => unreachable!("no function takes {other:?}"),
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Whatever is a column, a constant or not selected, each function's
    /// kernel gives what its call on each row gives, or its first error.
    #[test]
    fn a_kernel_is_its_row_call(seed in any::<u64>()) {
        let mut rng = Rng::new(seed);
        for func in Func::all() {
            let n = 9;
            // More arguments, of any type, where they may be.
            let mut kinds = func.args().to_vec();
            if !func.is_strict() && func.name() != "quote_nullable" {
                let any = [TypeKind::Text, TypeKind::Int4, TypeKind::Bpchar, TypeKind::Bytea];
                (0..rng.below(4)).for_each(|_| kinds.push(rng.pick(&any)));
            }
            let rows: Vec<Vec<Datum>> = (0..n)
                .map(|_| kinds.iter().map(|k| value(*k, &mut rng)).collect())
                .collect();
            let constant: Vec<bool> = kinds.iter().map(|_| rng.chance(3)).collect();
            let cols = kinds.iter().enumerate().map(|(k, kind)| {
                let mut c = Column::with_capacity(SqlType::of(*kind), n).unwrap();
                rows.iter().for_each(|r| c.push(&r[k]).unwrap());
                c
            });
            let batch = Batch::new(cols.collect(), n);
            let args = constant.iter().enumerate().map(|(k, same)| {
                if *same {
                    let ty = SqlType::of(kinds[k]);
                    Expr::Literal { value: rows[0][k].clone(), ty }
                } else {
                    Expr::Column(k)
                }
            });
            let e = Expr::Func { func, args: args.collect() };
            let picked: Vec<u32> = (0..n as u32).filter(|_| !rng.chance(3)).collect();
            let sel = if rng.chance(2) { Sel::All(n) } else { Sel::Some(&picked) };
            let mut each = Vec::new();
            sel.for_each(|i| each.push((i, eval_row(&e, &rows[i], &Env::default()))));
            let want: Result<Vec<(usize, Datum)>, ExecError> =
                each.into_iter().map(|(i, r)| Ok((i, r?))).collect();
            let got = eval(&e, &batch, sel, &Env::default()).map(|v| {
                let mut got = Vec::new();
                sel.for_each(|i| got.push((i, match &v {
                    Val::Col(c) => c.datum(i),
                    Val::Const(d, _) => d.clone(),
                })));
                got
            });
            // NaN is not itself.
            prop_assert_eq!(format!("{got:?}"), format!("{want:?}"), "{:?} of {:?}", e, rows);
        }
    }
}

#[test]
fn an_oid_and_a_signature_name_one_function() {
    let all: Vec<Func> = Func::all().collect();
    for (i, f) in all.iter().enumerate() {
        assert_eq!(Func::by_oid(f.oid()), Some(*f));
        for g in &all[..i] {
            assert_ne!(f.oid(), g.oid(), "{f:?} and {g:?}");
            // `format` is two entries, for one argument and for more.
            let same = f.name() == g.name() && f.args() == g.args();
            assert!(!same || f.name() == "format", "{f:?} and {g:?}");
        }
    }
    assert_eq!(Func::by_oid(0), None);
    let bpchar = Func::named("length", &[TypeKind::Bpchar]).map(Func::oid);
    assert_eq!(bpchar, Some(1318));
    assert_eq!(Func::named("length", &[TypeKind::Int4]), None);
    assert_eq!(Func::named("length", &[TypeKind::Text; 2]), None);
    // Any number of any type, after what is declared.
    let any = [TypeKind::Text, TypeKind::Date, TypeKind::Int4];
    assert_eq!(Func::named("concat_ws", &any).map(Func::oid), Some(3059));
    assert_eq!(Func::named("concat_ws", &any[1..]), None);
    assert_eq!(format!("{:?}", all[0]), "abs#1394");
}

fn text(s: &str) -> Expr {
    Expr::lit(Datum::Text(s.into()))
}

fn repeat(s: &str, n: i32) -> Expr {
    let args = vec![text(s), Expr::lit(Datum::Int4(n))];
    call("repeat", &[TypeKind::Text, TypeKind::Int4], args)
}

#[test]
fn a_long_result_is_refused_before_it_is_built() {
    let budget = MemoryBudget::new(1 << 20);
    let env = Env {
        budget: Some(&budget),
        ..Env::default()
    };
    let long = repeat("abcd", 100_000_000);
    let state = |r: Result<Datum, ExecError>| r.unwrap_err().state;
    assert_eq!(state(eval_row(&long, &[], &env)), SqlState::OutOfMemory);
    let args = vec![text("%*s"), Expr::lit(Datum::Int4(100_000_000)), text("x")];
    let kinds = [TypeKind::Text, TypeKind::Int4, TypeKind::Text];
    let wide = call("format", &kinds, args);
    assert_eq!(state(eval_row(&wide, &[], &env)), SqlState::OutOfMemory);
    // A column that fits holds its memory until it is dropped.
    let mut c = Column::with_capacity(SqlType::TEXT, 4).unwrap();
    (0..4).for_each(|_| c.push(&Datum::Text("abcd".into())).unwrap());
    let of = |n: i32| {
        let args = [
            Val::Col(Cow::Borrowed(&c)),
            Val::Const(Datum::Int4(n), SqlType::INT4),
        ];
        let f = Func::named("repeat", &[TypeKind::Text, TypeKind::Int4]).unwrap();
        f.kernel(&args, 4, Sel::All(4), &env)
    };
    let kept = of(20_000).unwrap();
    assert!(budget.used() >= 320_000);
    drop(kept);
    assert_eq!(budget.used(), 0);
    assert_eq!(of(100_000).unwrap_err().state, SqlState::OutOfMemory);
    assert_eq!(budget.used(), 0);
}

#[test]
fn only_a_short_call_of_constants_is_folded() {
    let fold = |e: Expr| e.fold(&[]).unwrap();
    let ab = Expr::Literal {
        value: Datum::Text("abab".into()),
        ty: SqlType::TEXT,
    };
    assert_eq!(fold(repeat("ab", 2)), ab);
    let long = repeat("ab", 10_000_000);
    assert_eq!(fold(long.clone()), long);
    // `concat` prints as the session's settings say.
    let stable = call("concat", &[TypeKind::Text], vec![text("a")]);
    assert_eq!(fold(stable.clone()), stable);
    let null = call("upper", &[TypeKind::Text], vec![Expr::null(SqlType::TEXT)]);
    assert_eq!(fold(null), Expr::null(SqlType::TEXT));
    // Not strict: a null is a value it is computed on.
    let nulls = call(
        "num_nulls",
        &[TypeKind::Text],
        vec![Expr::null(SqlType::TEXT)],
    );
    assert_eq!(fold(nulls), Expr::lit(Datum::Int4(1)));
    let bad = call("chr", &[TypeKind::Int4], vec![Expr::lit(Datum::Int4(0))]);
    assert_eq!(
        bad.fold(&[]).unwrap_err().state,
        SqlState::ProgramLimitExceeded
    );
}

#[test]
fn hints_are_postgres_s() {
    let hint = |e: Expr| {
        eval_row(&e, &[], &Env::default())
            .unwrap_err()
            .hint
            .unwrap()
    };
    let one = |name: &str, s: &str| call(name, &[TypeKind::Text], vec![text(s)]);
    assert!(hint(one("unistr", "\\x")).starts_with("Unicode escapes must be"));
    assert!(hint(one("format", "%")).starts_with("For a single"));
    assert!(hint(one("format", "%y")).starts_with("For a single"));
}

#[test]
fn only_a_null_or_a_function_that_makes_one_is_nullable() {
    let nullable = |name: &str, kind| {
        let e = call(name, &[kind], vec![Expr::Column(0)]);
        e.nullable(&[crate::types::Field::new("", SqlType::of(kind), false)])
    };
    assert!(!nullable("upper", TypeKind::Text));
    assert!(nullable("scale", TypeKind::Numeric));
}
