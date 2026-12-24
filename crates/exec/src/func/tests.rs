//! Every function's kernel against its call on one row, and what tests on
//! recorded answers do not reach: selections, constants, memory.

use std::borrow::Cow;
use std::sync::atomic::{AtomicI64, Ordering::Relaxed};

use proptest::prelude::*;
use pscale_crypto::SeededRandom;
use pscale_sim::Entropy;

use super::Func;
use crate::batch::{Batch, Column, Sel};
use crate::error::{ExecError, SqlState};
use crate::eval::{Val, eval};
use crate::expr::{BinaryOp, Expr, Folding};
use crate::memory::MemoryBudget;
use crate::scalar::eval::{Env, Patterns, eval_row};
use crate::scalar::session::Session;
use crate::testgen::{Rng, call};
use crate::types::array::{Dim, build};
use crate::types::{Datum, Interval, Numeric, SqlType, TimeTz, TypeKind};

/// A session whose clock moves at every look, seeded with the same
/// numbers each time.
fn session() -> Session {
    let at = AtomicI64::new(760_000_000_123_456);
    Session::new(
        Box::new(move || at.fetch_add(1_000_001, Relaxed)),
        Box::new(SeededRandom::new(Entropy::new(7))),
    )
}

/// A value a function may be given; seldom one that takes much memory.
fn value(kind: TypeKind, rng: &mut Rng) -> Datum {
    if rng.chance(8) {
        return Datum::Null;
    }
    let small = rng.below(12) as i32 - 3;
    let words = [
        "",
        "a",
        "ab",
        "é",
        "日本",
        "hex",
        "base64",
        "00ff",
        "EST",
        "Europe/Paris",
        "\\0061",
        " x ",
        "YQ==",
        "epoch",
        "week",
        "Hour",
        "decade",
        "FM9,990.0",
        "S999",
        "YYYY-MM-DD",
        "FMDay HH12 AM",
        "12.5",
        "2024-02-29",
        "(.)|x*",
        "gi",
        "\\1",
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
            Numeric::NEG_INFINITY,
            Numeric {
                mantissa: i128::MAX,
                scale: 0,
            },
            Numeric {
                mantissa: -i128::MAX,
                scale: rng.clone().pick(&[0, 38, 16_383]),
            },
        ])),
        TypeKind::Text | TypeKind::Name | TypeKind::PgNodeTree => Datum::Text(word().into()),
        TypeKind::Oid => Datum::Oid(small as u32),
        TypeKind::Regclass => Datum::Word(kind, small.into()),
        TypeKind::Bpchar => Datum::Bpchar(word().into()),
        TypeKind::Bytea => Datum::Bytea(word().as_bytes().into()),
        TypeKind::Date => Datum::Date(rng.pick(&[i32::MAX, i32::MIN, 0, -7, 8_800, 2_145_031_948])),
        TypeKind::Time => Datum::Time(rng.pick(&[0, 1, 86_400_000_000, 45_296_789_012])),
        TypeKind::TimeTz => Datum::TimeTz(TimeTz {
            micros: rng.pick(&[0, 86_400_000_000, 45_296_789_012]),
            zone: small * 3_600,
        }),
        TypeKind::Timestamp => Datum::Timestamp(time(rng)),
        TypeKind::TimestampTz => Datum::TimestampTz(time(rng)),
        TypeKind::Interval => Datum::Interval(rng.pick(&[
            Interval::INFINITY,
            Interval::NEG_INFINITY,
            Interval {
                months: small,
                days: -small,
                micros: 86_399_999_999 * i64::from(small),
            },
            Interval {
                months: i32::MAX,
                days: small,
                micros: 0,
            },
        ])),
        // A version and a variant.
        TypeKind::Uuid => {
            let mut v = [small as u8; 16];
            v[6] = rng.pick(&[0x1F, 0x40]);
            v[8] = rng.pick(&[0x80, 0]);
            Datum::Uuid(v)
        }
        TypeKind::Bool
        | TypeKind::Json
        | TypeKind::Jsonb
        | TypeKind::JsonPath
        | TypeKind::Inet
        | TypeKind::Cidr
        | TypeKind::Macaddr
        | TypeKind::Macaddr8
        | TypeKind::Bit
        | TypeKind::Money
        | TypeKind::Char
        | TypeKind::Vector
        | TypeKind::Varbit => crate::testgen::value(rng, kind),
        TypeKind::Array(_) => array(rng, kind.element().expect("an array")),
        other => unreachable!("no function takes {other:?}"),
    }
}

/// An array of one dimension, none or two, seldom with a null.
fn array(rng: &mut Rng, element: TypeKind) -> Datum {
    let lens: &[i32] = rng.pick(&[&[], &[1], &[3], &[9], &[1, 2]]);
    let dims: Vec<Dim> = lens.iter().map(|&len| Dim { len, lower: 1 }).collect();
    let each = |_| {
        Ok(match rng.chance(20) {
            true => Datum::Null,
            false => value(element, rng),
        })
    };
    Datum::Array(build::<ExecError>(element, &dims, each).expect("a small array"))
}

fn time(rng: &mut Rng) -> i64 {
    rng.pick(&[
        i64::MAX,
        i64::MIN,
        0,
        -1,
        760_000_000_123_456,
        9_223_371_331_199_999_999,
        -211_813_488_000_000_000,
    ])
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Whatever is a column, a constant or not selected, each function's
    /// kernel gives what its call on each row gives, or its first error.
    #[test]
    fn a_kernel_is_its_row_call(seed in any::<u64>()) {
        let mut rng = Rng::new(seed);
        // A batch of `uuidv7()` looks at the clock once.
        for func in Func::all().filter(|f| f.oid() != 6429) {
            let n = 9;
            // More arguments, of any type, where they may be.
            let mut kinds = func.args().to_vec();
            let few = ["quote_nullable", "overlaps", "similar_escape", "format_type"];
            if !func.is_strict() && !func.acts() && !few.contains(&func.name()) {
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
            let (a, b) = (session(), session());
            let patterns = Patterns::new(None);
            let [row, mut batched] = [&a, &b].map(|s| Env { session: Some(s), ..Env::default() });
            batched.patterns = Some(&patterns);
            let mut each = Vec::new();
            sel.for_each(|i| each.push((i, eval_row(&e, &rows[i], &row))));
            let want: Result<Vec<(usize, Datum)>, ExecError> =
                each.into_iter().map(|(i, r)| Ok((i, r?))).collect();
            let got = eval(&e, &batch, sel, &batched).map(|v| {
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

/// Calls that take many times the budget if each of their parts is only
/// checked alone, or after it is written.
#[test]
fn a_call_s_parts_count_together() {
    let budget = MemoryBudget::new(4 << 20);
    let env = Env {
        budget: Some(&budget),
        ..Env::default()
    };
    let refused = |name: &str, kinds: &[TypeKind], args: Vec<Expr>| {
        let e = call(name, kinds, args);
        let got = eval_row(&e, &[], &env).unwrap_err();
        assert_eq!(got.state, SqlState::OutOfMemory, "{name}");
        let one = Batch::new(vec![], 1);
        let got = eval(&e, &one, Sel::All(1), &env).unwrap_err();
        assert_eq!(got.state, SqlState::OutOfMemory, "{name}");
        assert_eq!(budget.used(), 0);
    };
    let mb = || repeat("a", 1_000_000);
    refused("num_nulls", &[TypeKind::Text; 5], vec![mb(); 5]);
    refused("concat", &[TypeKind::Text; 5], vec![mb(); 5]);
    let ones = std::iter::repeat_n(Expr::lit(Datum::Int4(1)), 9);
    let kinds: Vec<TypeKind> = [TypeKind::Text; 1]
        .into_iter()
        .chain([TypeKind::Int4; 9])
        .collect();
    refused(
        "concat_ws",
        &kinds,
        std::iter::once(mb()).chain(ones).collect(),
    );
    let bytes = || Expr::lit(Datum::Bytea(vec![0; 300_000].into()));
    let kinds = [TypeKind::Text, TypeKind::Bytea];
    refused("format", &kinds, vec![text(&"%1$s%1$L".repeat(5)), bytes()]);
    let escape = vec![
        Expr::lit(Datum::Bytea(vec![0; 2_000_000].into())),
        text("escape"),
    ];
    refused("encode", &[TypeKind::Bytea, TypeKind::Text], escape);
    let many = text(&"%1$s".repeat(500_000));
    let kinds = [TypeKind::Text, TypeKind::Int8];
    refused(
        "format",
        &kinds,
        vec![many, Expr::lit(Datum::Int8(i64::MIN))],
    );
    let set = repeat("é", 1_000_000);
    let args = vec![text("a"), set.clone(), text("")];
    refused("translate", &[TypeKind::Text; 3], args);
    refused("btrim", &[TypeKind::Text; 2], vec![text("a"), set]);
    let list = Expr::InList {
        arg: Box::new(text("b")),
        list: vec![mb(); 5],
        negated: false,
    };
    assert_eq!(
        eval_row(&list, &[], &env).unwrap_err().state,
        SqlState::OutOfMemory
    );
    let deep = (0..5).fold(mb(), |e, _| mb().binary(BinaryOp::Concat, e));
    assert_eq!(
        eval_row(&deep, &[], &env).unwrap_err().state,
        SqlState::OutOfMemory
    );
}

#[test]
fn what_a_plan_s_constants_take_is_bounded_together() {
    let folding = Folding::default();
    let e = repeat("abcd", 100_000);
    let folded = (0..100)
        .filter(|_| e.fold_in(&[], &folding).unwrap() != e)
        .count();
    assert_eq!(folded, 2);
    // A constant that takes nothing still folds.
    let n = call("length", &[TypeKind::Text], vec![text("abc")]);
    assert_eq!(n.fold_in(&[], &folding).unwrap(), Expr::lit(Datum::Int4(3)));
    // `||` counts too.
    let twice = e.clone().binary(BinaryOp::Concat, e.clone());
    assert_eq!(twice.fold_in(&[], &folding).unwrap(), twice);
}

#[test]
fn a_length_in_bits_past_an_int4_is_refused() {
    use super::string::bits;
    assert_eq!(bits((1 << 28) - 1), Ok(i32::MAX - 7));
    let e = bits(1 << 28).unwrap_err();
    assert_eq!(e.message, "integer out of range");
}

#[test]
fn the_numeric_no_magnitude_fits_is_never_made() {
    let n = |mantissa, scale| Expr::lit(Datum::Numeric(Numeric { mantissa, scale }));
    let state = |op, a: Expr, b: Expr| {
        eval_row(&a.binary(op, b), &[], &Env::default())
            .unwrap_err()
            .state
    };
    let range = SqlState::NumericValueOutOfRange;
    assert_eq!(state(BinaryOp::Sub, n(-i128::MAX, 0), n(1, 0)), range);
    assert_eq!(state(BinaryOp::Mul, n(-(1 << 126), 0), n(2, 0)), range);
    let lcm = call(
        "lcm",
        &[TypeKind::Numeric; 2],
        vec![n(1 << 126, 0), n(1 << 127 >> 1, 0)],
    );
    assert!(eval_row(&lcm, &[], &Env::default()).is_ok());
    // The most digits a product's scale can lose.
    let small = n(9 * 10i128.pow(37), 16_383);
    let product = small.binary(BinaryOp::Mul, n(1, 38));
    let want = Datum::Numeric(Numeric {
        mantissa: 1,
        scale: 16_383,
    });
    assert_eq!(eval_row(&product, &[], &Env::default()), Ok(want));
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

/// Without a session nothing is random and there is no time.
#[test]
fn a_volatile_function_needs_a_session() {
    // `host_tests` has those that ask the server.
    let volatile = Func::all().filter(|f| f.is_volatile() && !f.acts());
    let volatile: Vec<Func> = volatile.collect();
    assert_eq!(volatile.len(), 12);
    for func in volatile {
        let args = func.args().iter().map(|k| match k {
            TypeKind::Int8 => Expr::lit(Datum::Int8(1)),
            TypeKind::Int4 => Expr::lit(Datum::Int4(1)),
            TypeKind::Interval => Expr::lit(Datum::Interval(Interval::default())),
            TypeKind::Numeric => Expr::lit(Datum::Numeric(Numeric::from_i64(1))),
            _ => Expr::lit(Datum::Float8(0.5)),
        });
        let args = args.collect();
        let e = Expr::Func { func, args };
        assert!(e.is_volatile() && e.is_stable());
        assert_eq!(e.fold(&[]).unwrap(), e);
        let one = Batch::new(vec![], 1);
        let got = eval(&e, &one, Sel::All(1), &Env::default()).unwrap_err();
        assert_eq!(got.state, SqlState::FeatureNotSupported);
        let got = eval_row(&e, &[], &Env::default()).unwrap_err();
        assert_eq!(got.state, SqlState::FeatureNotSupported);
        let s = session();
        let env = Env {
            session: Some(&s),
            ..Env::default()
        };
        assert!(matches!(
            eval(&e, &one, Sel::All(1), &env).unwrap(),
            Val::Col(_)
        ));
    }
}
