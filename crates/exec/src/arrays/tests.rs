//! Every operation's kernel against its call on one row, and what tests on
//! recorded answers do not reach: long lists, draws, limits, corrupt bytes.

use proptest::prelude::*;
use pscale_crypto::SeededRandom;
use pscale_sim::Entropy;

use super::{ArrayFunc, ArrayOp, Bounds, Test};
use crate::batch::{Batch, Column, Sel};
use crate::error::{ExecError, SqlState};
use crate::eval::{Val, eval};
use crate::expr::{BinaryOp, Expr};
use crate::memory::MemoryBudget;
use crate::scalar::eval::{Env, eval_row};
use crate::scalar::session::Session;
use crate::testgen::{Rng, value};
use crate::types::array::{self, ArrayRef, Dim, tag};
use crate::types::{Datum, Numeric, SqlType, TypeKind};

fn session() -> Session {
    let random = SeededRandom::new(Entropy::new(7));
    Session::new(Box::new(|| 0), Box::new(random))
}

/// Every kind that has values and arrays; a `varchar` is a `text` in one.
fn kinds() -> impl Iterator<Item = TypeKind> {
    let has = |k: &TypeKind| k.array().is_some() && *k != TypeKind::Varchar && k.is_comparable();
    TypeKind::ALL.into_iter().filter(has)
}

fn array_of(kind: TypeKind) -> SqlType {
    SqlType::of(kind.array().unwrap())
}

/// An array of `items`, whose first subscript is `lower`.
fn array(kind: TypeKind, items: &[Datum], lower: i32) -> Datum {
    let len = items.len() as i32;
    let dims = [Dim { len, lower }];
    let each = |i: usize| Ok::<_, ExecError>(items[i].clone());
    Datum::Array(array::build(kind, &dims[..usize::from(len > 0)], each).unwrap())
}

fn ints(items: &[i32]) -> Datum {
    let items: Vec<Datum> = items.iter().map(|i| Datum::Int4(*i)).collect();
    array(TypeKind::Int4, &items, 1)
}

/// A small array or a null, of values that often meet, now and then of two
/// dimensions.
fn random(kind: TypeKind, rng: &mut Rng) -> Datum {
    if rng.chance(8) {
        return Datum::Null;
    }
    let n = rng.below(5) as i32;
    let dims = match rng.chance(4) && n > 0 {
        true => vec![Dim { len: 2, lower: 0 }, Dim { len: n, lower: 1 }],
        false => vec![
            Dim {
                len: n,
                lower: rng.below(3) as i32
            };
            usize::from(n > 0)
        ],
    };
    let some: Vec<Datum> = (0..3).map(|_| value(rng, kind)).collect();
    let each = |_| {
        Ok::<_, ExecError>(if rng.chance(6) {
            Datum::Null
        } else {
            rng.pick(&some)
        })
    };
    Datum::Array(array::build(kind, &dims, each).unwrap())
}

/// An operation, its arguments' kinds and its result's type, on elements of
/// `kind`.
fn operations(kind: TypeKind) -> Vec<(ArrayOp, Vec<TypeKind>, SqlType)> {
    let (of, whole, int) = (SqlType::of(kind), array_of(kind), TypeKind::Int4);
    let side = |lower, upper| Bounds { lower, upper };
    let mut all = vec![
        (ArrayOp::Build { nested: false }, vec![kind; 3], whole),
        (ArrayOp::Build { nested: true }, vec![whole.kind; 2], whole),
        (ArrayOp::Element, vec![whole.kind, int], of),
        (ArrayOp::Element, vec![whole.kind, int, int], of),
        (
            ArrayOp::Slice(Box::new([side(true, true)])),
            vec![whole.kind, int, int],
            whole,
        ),
        (
            ArrayOp::Slice(Box::new([side(false, true), side(true, false)])),
            vec![whole.kind, int, int],
            whole,
        ),
        (ArrayOp::Set(None), vec![whole.kind, int, kind], whole),
        (
            ArrayOp::Set(Some(Box::new([side(true, true)]))),
            vec![whole.kind, int, int, whole.kind],
            whole,
        ),
    ];
    for op in [BinaryOp::Eq, BinaryOp::Ne, BinaryOp::Lt, BinaryOp::Ge] {
        for test in [false, true] {
            let op = ArrayOp::Any {
                test: Test::Op(op),
                all: test,
            };
            all.push((op, vec![kind, whole.kind], SqlType::BOOL));
        }
    }
    for f in ArrayFunc::all() {
        // `array_fill` takes lengths, which are tested apart; dates are not
        // split into strings.
        let Some(args) = f.args(tag(kind)).filter(|_| f.name() != "array_fill") else {
            continue;
        };
        if let Some(ret) = f.ret(&args) {
            all.push((ArrayOp::Call(f), args, SqlType::of(ret)));
        }
    }
    all
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// Whatever is a column, a constant or not selected, each operation's
    /// kernel gives what its call on each row gives, or its first error.
    #[test]
    fn a_kernel_is_its_row_call(seed in any::<u64>()) {
        let mut rng = Rng::new(seed);
        for (op, args, ty) in kinds().flat_map(operations) {
            let n = 7;
            let rows: Vec<Vec<Datum>> = (0..n).map(|_| args.iter().map(|k| match k.element() {
                Some(e) => random(e, &mut rng),
                None if *k == TypeKind::Int4 => Datum::Int4(rng.below(5) as i32 - 1),
                None => value(&mut rng, *k),
            }).collect()).collect();
            let cols = args.iter().enumerate().map(|(k, kind)| {
                let of: Vec<Datum> = rows.iter().map(|r| r[k].clone()).collect();
                Column::from_datums(SqlType::of(*kind), &of).unwrap()
            });
            let batch = Batch::new(cols.collect(), n);
            let operands = args.iter().enumerate().map(|(k, kind)| match rng.chance(3) {
                true => Expr::Literal { value: rows[0][k].clone(), ty: SqlType::of(*kind) },
                false => Expr::Column(k),
            });
            let e = Expr::Array { op, args: operands.collect(), ty };
            let picked: Vec<u32> = (0..n as u32).filter(|_| !rng.chance(3)).collect();
            let sel = if rng.chance(2) { Sel::All(n) } else { Sel::Some(&picked) };
            let (a, b) = (session(), session());
            let [row, batched] = [&a, &b].map(|s| Env { session: Some(s), ..Env::default() });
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

    /// A list that is looked up answers as one that is gone through.
    #[test]
    fn a_long_list_finds_what_a_loop_finds(seed in any::<u64>(), len in 1usize..120) {
        let mut rng = Rng::new(seed);
        for kind in [TypeKind::Int2, TypeKind::Int4, TypeKind::Int8, TypeKind::Oid, TypeKind::Text] {
            let x = |rng: &mut Rng| match (kind, rng.below(80) as i64 - i64::from(kind != TypeKind::Oid)) {
                _ if rng.chance(9) => Datum::Null,
                (TypeKind::Int2, v) => Datum::Int2(v as i16),
                (TypeKind::Int4, v) => Datum::Int4(if v == 0 { i32::MIN } else { v as i32 }),
                (TypeKind::Int8, v) => Datum::Int8(v << 40),
                (TypeKind::Oid, v) => Datum::Oid(v as u32),
                (_, v) => Datum::Text("abcdefg".repeat(v as usize % 5).into()),
            };
            let nulls = rng.chance(2);
            let items = std::iter::repeat_with(|| x(&mut rng)).filter(|v| nulls || !v.is_null());
            let list = array(kind, &items.take(len).collect::<Vec<_>>(), 1);
            let rows: Vec<Datum> = (0..50).map(|_| x(&mut rng)).collect();
            let column = Column::from_datums(SqlType::of(kind), &rows).unwrap();
            let batch = Batch::new(vec![column], rows.len());
            for (op, all) in [(BinaryOp::Eq, false), (BinaryOp::Ne, true)] {
                let list = Expr::Literal { value: list.clone(), ty: array_of(kind) };
                let e = Expr::Array {
                    op: ArrayOp::Any { test: Test::Op(op), all },
                    args: vec![Expr::Column(0), list],
                    ty: SqlType::BOOL,
                };
                let got = eval(&e, &batch, Sel::All(rows.len()), &Env::default()).unwrap();
                let Val::Col(got) = got else { panic!("a column") };
                for (i, x) in rows.iter().enumerate() {
                    let want = eval_row(&e, std::slice::from_ref(x), &Env::default()).unwrap();
                    prop_assert_eq!(got.datum(i), want, "{:?} in {:?}", x, e);
                }
            }
        }
    }

    /// Bytes that are no array are told from those that are, and never read
    /// past their ends.
    #[test]
    fn corrupt_bytes_are_no_array(seed in any::<u64>()) {
        let mut rng = Rng::new(seed);
        for kind in kinds() {
            let Datum::Array(good) = random(kind, &mut rng) else { continue };
            prop_assert!(ArrayRef::checked(&good, kind).is_some());
            let mut bad = good.to_vec();
            match rng.below(3) {
                0 => bad.truncate(rng.below(good.len() as u64) as usize),
                1 => bad.push(rng.below(256) as u8),
                _ => {
                    let at = rng.below(good.len() as u64) as usize;
                    bad[at] ^= 1 << rng.below(8);
                }
            }
            if let Some(a) = ArrayRef::checked(&bad, kind) {
                prop_assert_eq!(a.datums().count(), a.len());
                a.dims().for_each(drop);
            }
        }
    }
}

fn call(
    name: &str,
    args: Vec<Datum>,
    kinds: &[TypeKind],
    env: &Env<'_>,
) -> Result<Datum, ExecError> {
    let f = ArrayFunc::all().find(|f| f.name() == name && f.ret(kinds).is_some());
    let f = f.expect("a function");
    let ty = SqlType::of(f.ret(kinds).unwrap());
    ArrayOp::Call(f).call(&args, ty, env)
}

const INTS: TypeKind = match TypeKind::Int4.array() {
    Some(k) => k,
    None => TypeKind::Int4,
};

#[test]
fn a_shuffle_keeps_every_element_and_a_sample_repeats_none() {
    let session = session();
    let env = Env {
        session: Some(&session),
        ..Env::default()
    };
    let of = |v: &Datum| -> Vec<Datum> {
        let Datum::Array(b) = v else {
            panic!("an array")
        };
        ArrayRef::of(b).datums().collect()
    };
    let items: Vec<i32> = (0..40).collect();
    let all = ints(&items);
    let sorted = |v: &Datum| {
        let mut v: Vec<i32> = of(v)
            .iter()
            .map(|d| match d {
                Datum::Int4(i) => *i,
                other => panic!("{other:?}"),
            })
            .collect();
        v.sort_unstable();
        v
    };
    let mut firsts = std::collections::BTreeSet::new();
    for _ in 0..60 {
        let v = call("array_shuffle", vec![all.clone()], &[INTS], &env).unwrap();
        assert_eq!(sorted(&v), items);
        firsts.insert(format!("{:?}", of(&v)[0]));
        let n = Datum::Int4(10);
        let v = call(
            "array_sample",
            vec![all.clone(), n],
            &[INTS, TypeKind::Int4],
            &env,
        );
        let mut some = sorted(&v.unwrap());
        some.dedup();
        assert_eq!(some.len(), 10);
    }
    // Any element comes first: 40 of them in 60 draws, about 31 are seen.
    assert!(firsts.len() > 20, "{firsts:?}");
    let alone = call("array_shuffle", vec![all], &[INTS], &Env::default());
    assert_eq!(alone.unwrap_err().state, SqlState::FeatureNotSupported);
}

#[test]
fn an_array_past_its_limits_is_refused_before_it_is_built() {
    let budget = MemoryBudget::new(1 << 20);
    let env = Env {
        budget: Some(&budget),
        ..Env::default()
    };
    let fill = |lengths: &[i32], env: &Env<'_>| {
        let args = vec![Datum::Int4(7), ints(lengths)];
        call("array_fill", args, &[TypeKind::Int4, INTS], env)
    };
    let state = |r: Result<Datum, ExecError>| r.unwrap_err().state;
    assert_eq!(state(fill(&[1_000_000], &env)), SqlState::OutOfMemory);
    assert!(fill(&[10_000], &env).is_ok());
    assert_eq!(budget.used(), 0);
    // More elements than any array has, without a budget.
    let env = Env::default();
    for lengths in [
        &[200_000_000][..],
        &[100_000, 100_000],
        &[i32::MAX, i32::MAX, i32::MAX],
    ] {
        assert_eq!(state(fill(lengths, &env)), SqlState::ProgramLimitExceeded);
    }
    assert_eq!(state(fill(&[1; 7], &env)), SqlState::ProgramLimitExceeded);
}

/// A cast around an operation reads the rows that it has, and no others.
#[test]
fn only_selected_rows_of_a_computed_array_are_printed() {
    let ty = SqlType::of(INTS);
    let rows = [ints(&[1]), ints(&[2, 3]), ints(&[])];
    let batch = Batch::new(vec![Column::from_datums(ty, &rows).unwrap()], 3);
    let append = ArrayFunc::all().find(|f| f.name() == "array_append");
    let e = Expr::Cast {
        arg: Box::new(Expr::Array {
            op: ArrayOp::Call(append.unwrap()),
            args: vec![Expr::Column(0), Expr::lit(Datum::Int4(9))],
            ty,
        }),
        to: SqlType::TEXT,
    };
    let Val::Col(got) = eval(&e, &batch, Sel::Some(&[1]), &Env::default()).unwrap() else {
        panic!("a column");
    };
    assert_eq!(got.datum(1), Datum::Text("{2,3,9}".into()));
    // And back again.
    let back = Expr::Cast {
        arg: Box::new(e),
        to: ty,
    };
    let Val::Col(got) = eval(&back, &batch, Sel::Some(&[1]), &Env::default()).unwrap() else {
        panic!("a column");
    };
    assert_eq!(got.datum(1), ints(&[2, 3, 9]));
}

/// What is many times as long as its argument is counted while it grows: the
/// ends of short elements, an integer for each `boolean`, digits after the
/// point.
#[test]
fn what_grows_beside_an_array_is_counted() {
    const MIB: usize = 1 << 20;
    let budget = MemoryBudget::new(3 * MIB);
    let env = Env {
        budget: Some(&budget),
        ..Env::default()
    };
    let small = Env::default();
    let state = |r: Result<Datum, ExecError>| r.map(drop).unwrap_err().state;
    let kinds = [TypeKind::Text; 2];
    let long = Datum::Text("a".repeat(MIB).into());
    let split = |env| {
        call(
            "string_to_array",
            vec![long.clone(), Datum::Null],
            &kinds,
            env,
        )
    };
    assert_eq!(state(split(&env)), SqlState::OutOfMemory);
    assert!(split(&small).is_ok());
    let cast = |value: &Datum, to: TypeKind, env: &Env<'_>| {
        let ty = SqlType::of(value.kind().unwrap());
        let arg = Box::new(Expr::Literal {
            value: value.clone(),
            ty,
        });
        eval_row(
            &Expr::Cast {
                arg,
                to: SqlType::of(to),
            },
            &[],
            env,
        )
    };
    let literal = Datum::Text(format!("{{{}a}}", "a,".repeat(MIB / 2)).into());
    let texts = TypeKind::Text.array().unwrap();
    assert_eq!(state(cast(&literal, texts, &env)), SqlState::OutOfMemory);
    assert!(cast(&literal, texts, &small).is_ok());
    let bools = array(TypeKind::Bool, &vec![Datum::Bool(true); MIB], 1);
    let args = vec![bools, Datum::Bool(true)];
    let kinds = [TypeKind::Bool.array().unwrap(), TypeKind::Bool];
    let at = |env| call("array_positions", args.clone(), &kinds, env);
    assert_eq!(state(at(&env)), SqlState::OutOfMemory);
    assert!(at(&small).is_ok());
    let tiny = Datum::Numeric(Numeric {
        mantissa: 1,
        scale: 16_000,
    });
    let long = array(TypeKind::Numeric, &vec![tiny; 400], 1);
    assert_eq!(
        state(cast(&long, TypeKind::Text, &env)),
        SqlState::OutOfMemory
    );
    let Datum::Text(all) = cast(&long, TypeKind::Text, &small).unwrap() else {
        panic!("a text");
    };
    assert_eq!(all.len(), 400 * 16_003 + 1);
    assert_eq!(budget.used(), 0);
    // A column's texts count together.
    let half = array(
        TypeKind::Numeric,
        &vec![
            Datum::Numeric(Numeric {
                mantissa: 1,
                scale: 16_000
            });
            60
        ],
        1,
    );
    let ty = SqlType::of(TypeKind::Numeric.array().unwrap());
    let batch = Batch::new(
        vec![Column::from_datums(ty, &[half.clone(), half.clone(), half]).unwrap()],
        3,
    );
    let e = Expr::Cast {
        arg: Box::new(Expr::Column(0)),
        to: SqlType::TEXT,
    };
    assert!(eval(&e, &batch, Sel::Some(&[1]), &env).is_ok());
    let e = eval(&e, &batch, Sel::All(3), &env).map(drop).unwrap_err();
    assert_eq!(e.state, SqlState::OutOfMemory);
    assert_eq!(budget.used(), 0);
}

#[test]
fn an_element_goes_in_front_where_the_subscripts_end() {
    let kinds = [TypeKind::Int4, INTS];
    let one = |lower| array(TypeKind::Int4, &[Datum::Int4(1)], lower);
    let last = i32::MAX - 1;
    let put = |lower| {
        call(
            "array_prepend",
            vec![Datum::Int4(1), one(lower)],
            &kinds,
            &Env::default(),
        )
    };
    let Datum::Array(b) = put(last).unwrap() else {
        panic!("an array")
    };
    assert_eq!(
        ArrayRef::of(&b).dim(0),
        Some(Dim {
            len: 2,
            lower: last
        })
    );
    assert_eq!(
        put(i32::MIN).unwrap_err().state,
        SqlState::NumericValueOutOfRange
    );
    let after = call(
        "array_append",
        vec![one(last), Datum::Int4(1)],
        &[INTS, TypeKind::Int4],
        &Env::default(),
    );
    assert_eq!(after.unwrap_err().state, SqlState::ProgramLimitExceeded);
}

/// A plan holds one for every value of an `INSERT`.
#[test]
fn an_expression_stays_within_a_cache_line() {
    assert_eq!(size_of::<Expr>(), 64);
}

/// What prints elements depends on the session's settings, so no plan keeps its answer.
#[test]
fn a_function_that_prints_elements_is_stable() {
    let stable = ArrayFunc::all().filter(|f| f.is_stable() && !f.is_volatile());
    let mut names: Vec<_> = stable.map(ArrayFunc::name).collect();
    names.sort_unstable();
    names.dedup();
    let all = "array_to_json array_to_string concat concat_ws format json_build_array \
               json_build_object jsonb_build_array jsonb_build_object row_to_json satisfies_hash_partition to_json to_jsonb";
    assert_eq!(names.join(" "), all);
}
