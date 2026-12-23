//! Functions that give rows against a row-at-a-time model, over inputs and
//! sets longer and shorter than a batch.

use super::ops::{run, show};
use crate::batch::Batch;
use crate::error::{ExecError, SqlState};
use crate::expr::{BinaryOp, Expr};
use crate::memory::MemoryBudget;
use crate::ops::{Context, build};
use crate::plan::{PhysicalPlan, SetCall};
use crate::scalar::eval::Env;
use crate::scalar::ops::parse;
use crate::sets::SetFunc;
use crate::testgen::source::MemSource;
use crate::testgen::{Rng, value};
use crate::types::array::{Dim, build as array};
use crate::types::{Datum, Field, Numeric, SqlType, TypeKind};

fn call(func: SetFunc, args: Vec<Expr>, ty: SqlType) -> SetCall {
    SetCall {
        func,
        args,
        cols: vec![Field::new("x", ty, true)],
    }
}

fn series(from: Expr, to: Expr) -> SetCall {
    call(
        SetFunc::Series(TypeKind::Int4),
        vec![from, to],
        SqlType::INT4,
    )
}

fn values(schema: Vec<Field>, rows: &[Vec<Datum>]) -> PhysicalPlan {
    let row = |r: &Vec<Datum>| {
        let lits = r.iter().zip(&schema).map(|(d, f)| match d {
            Datum::Null => Expr::null(f.ty),
            d => Expr::lit(d.clone()),
        });
        lits.collect()
    };
    let rows = rows.iter().map(row).collect();
    PhysicalPlan::Values { schema, rows }
}

fn int(v: i32) -> Expr {
    Expr::lit(Datum::Int4(v))
}

/// `id`, and how far two series go, either of which may be null.
fn input(rng: &mut Rng, n: usize, longest: u64) -> (Vec<Field>, Vec<Vec<Datum>>) {
    let field = |n: &str| Field::new(n, SqlType::INT4, true);
    let mut end = || match rng.below(8) {
        0 => Datum::Null,
        1 => Datum::Int4(rng.below(longest) as i32),
        _ => Datum::Int4(rng.below(5) as i32 - 1),
    };
    let rows = (0..n as i32).map(|id| vec![Datum::Int4(id), end(), end()]);
    let rows = rows.collect();
    (vec![field("id"), field("a"), field("b")], rows)
}

fn last(d: &Datum) -> i32 {
    match d {
        Datum::Int4(v) => *v,
        _ => 0,
    }
}

#[test]
fn sets_go_in_step_and_shorter_ones_are_padded() {
    for seed in 0..48 {
        let mut rng = Rng::new(seed);
        let (n, longest) = [(6, 6_000), (60, 2_500), (2_500, 12)][seed as usize % 3];
        let (schema, rows) = input(&mut rng, n, longest);
        let (outer, numbered) = (seed % 2 == 0, seed % 4 < 2);
        // Keeps rows whose first series is at one or more than a multiple of
        // `by`: for the larger, a row's first alone.
        let by = [3, 10_000][seed as usize / 8 % 2];
        let on = (outer && seed % 8 > 3).then(|| {
            Expr::Column(1)
                .binary(BinaryOp::Mod, int(by))
                .binary(BinaryOp::Eq, int(1))
        });
        let plan = PhysicalPlan::Expand {
            input: Box::new(values(schema, &rows)),
            carry: vec![0],
            sets: vec![
                series(int(1), Expr::Column(1)),
                series(int(1), Expr::Column(2)),
            ],
            ordinality: numbered.then(|| "n".into()),
            outer,
            on: on.clone(),
        };
        let mut want = Vec::new();
        for r in &rows {
            let (a, b) = (last(&r[1]), last(&r[2]));
            let before = want.len();
            for i in 1..=a.max(b) {
                let at = |end: i32| {
                    if i <= end {
                        Datum::Int4(i)
                    } else {
                        Datum::Null
                    }
                };
                if on.is_some() && (i > a || i % by != 1) {
                    continue;
                }
                let mut row = vec![r[0].clone(), at(a), at(b)];
                row.extend(numbered.then_some(Datum::Int8(i.into())));
                want.push(row);
            }
            if outer && want.len() == before {
                let mut row = vec![r[0].clone(), Datum::Null, Datum::Null];
                row.extend(numbered.then_some(Datum::Null));
                want.push(row);
            }
        }
        let got = run(&plan, &MemSource::new(), &MemoryBudget::new(1 << 30)).unwrap();
        assert_eq!(show(&got), show(&want), "seed {seed}");
    }
}

#[test]
fn integer_series_reach_their_types_ends() {
    let ends = |k: fn(i64) -> Datum, from: i64, to: i64, by: i64| {
        let ty = SqlType::of(k(0).kind().unwrap());
        let args = [from, to, by].map(|v| Expr::lit(k(v))).into();
        let plan = PhysicalPlan::Expand {
            input: Box::new(values(vec![], &[vec![]])),
            carry: vec![],
            sets: vec![call(SetFunc::Series(ty.kind), args, ty)],
            ordinality: None,
            outer: false,
            on: None,
        };
        let rows = run(&plan, &MemSource::new(), &MemoryBudget::new(1 << 30)).unwrap();
        rows.into_iter().flatten().collect::<Vec<Datum>>()
    };
    let int4 = |v: i64| Datum::Int4(v as i32);
    let (low, high) = (i64::from(i32::MIN), i64::from(i32::MAX));
    assert_eq!(ends(int4, low, high, high), [low, -1, high - 1].map(int4));
    assert_eq!(ends(int4, high, low, low), [high, -1].map(int4));
    let all = ends(Datum::Int8, i64::MIN, i64::MAX, i64::MAX);
    assert_eq!(all, [i64::MIN, -1, i64::MAX - 1].map(Datum::Int8));
    assert_eq!(ends(Datum::Int8, i64::MAX, i64::MAX, 1).len(), 1);
}

/// Postgres's numeric goes on past 38 digits; here the row that would need
/// more fails, after those before it.
#[test]
fn rows_before_a_failure_are_given_first() {
    let most = Numeric {
        mantissa: 10i128.pow(38) - 1,
        scale: 0,
    };
    let from = Numeric {
        mantissa: most.mantissa - 2,
        scale: 0,
    };
    let ty = SqlType::NUMERIC;
    let args = [
        from,
        most,
        Numeric {
            mantissa: 10,
            scale: 1,
        },
    ];
    let plan = PhysicalPlan::Expand {
        input: Box::new(values(vec![], &[vec![]])),
        carry: vec![],
        sets: vec![call(
            SetFunc::Series(TypeKind::Numeric),
            args.map(|n| Expr::lit(Datum::Numeric(n))).into(),
            ty,
        )],
        ordinality: None,
        outer: true,
        on: None,
    };
    let (src, budget) = (MemSource::new(), MemoryBudget::new(1 << 30));
    let cx = Context {
        env: Env::default(),
        source: &src,
        interrupt: None,
    };
    let mut op = build(&plan, &budget).unwrap();
    let mut b = Batch::empty();
    assert!(op.next(&cx, &mut b).unwrap());
    assert_eq!(b.rows(), 1);
    let e = op.next(&cx, &mut b).unwrap_err();
    assert_eq!(e.state, SqlState::NumericValueOutOfRange);
}

/// Sets in step end with the first that fails: no row holds a null for a
/// value that could not be made.
#[test]
fn a_set_that_fails_ends_those_beside_it() {
    let day = |days| {
        let interval = crate::types::Interval {
            months: 0,
            days,
            micros: 0,
        };
        Expr::lit(Datum::Interval(interval))
    };
    let times = |from: i64, days| {
        call(
            SetFunc::Series(TypeKind::Timestamp),
            vec![
                Expr::lit(Datum::Timestamp(from)),
                Expr::lit(Datum::Timestamp(i64::MAX)),
                day(days),
            ],
            SqlType::of(TypeKind::Timestamp),
        )
    };
    // 294276-12-28, the fourth day before there are no more: as in Postgres a row comes
    // once the value after it is made.
    let near = 9_223_371_331_200_000_000 - 4 * 86_400_000_000;
    for (sets, given) in [
        (vec![times(near, 1), series(int(1), int(100))], 3),
        (vec![series(int(1), int(100)), times(near, 1)], 3),
        (vec![times(near, 1), times(near, 2)], 1),
        (vec![times(near, 2), times(near, 1)], 1),
    ] {
        for outer in [false, true] {
            let plan = PhysicalPlan::Expand {
                input: Box::new(values(vec![], &[vec![]])),
                carry: vec![],
                sets: sets.clone(),
                ordinality: Some("n".into()),
                outer,
                on: outer.then(|| Expr::lit(Datum::Bool(true))),
            };
            let (src, budget) = (MemSource::new(), MemoryBudget::new(1 << 30));
            let cx = Context {
                env: Env::default(),
                source: &src,
                interrupt: None,
            };
            let mut op = build(&plan, &budget).unwrap();
            let mut b = Batch::empty();
            assert!(op.next(&cx, &mut b).unwrap());
            let mut live = Vec::new();
            b.live().for_each(|i| live.push(i));
            assert_eq!(live.len(), given);
            assert!(
                live.into_iter()
                    .all(|i| b.columns.iter().all(|c| c.is_valid(i)))
            );
            let e = op.next(&cx, &mut b).unwrap_err();
            assert_eq!(e.state, SqlState::DatetimeFieldOverflow);
        }
    }
}

/// A long string beside each of many rows is not copied a whole batch's times.
#[test]
fn a_batch_repeats_only_so_many_bytes() {
    const LONG: usize = 1 << 20;
    let schema = vec![Field::new("s", SqlType::TEXT, false)];
    let rows = vec![vec![Datum::Text("x".repeat(LONG).into())]; 3];
    let plan = PhysicalPlan::Expand {
        input: Box::new(values(schema, &rows)),
        carry: vec![0],
        sets: vec![series(int(1), int(50))],
        ordinality: None,
        outer: false,
        on: None,
    };
    let (src, budget) = (MemSource::new(), MemoryBudget::new(1 << 30));
    let cx = Context {
        env: Env::default(),
        source: &src,
        interrupt: None,
    };
    let mut op = build(&plan, &budget).unwrap();
    let (mut b, mut n) = (Batch::empty(), 0);
    while op.next(&cx, &mut b).unwrap() {
        n += b.rows();
        assert!(b.rows() <= 5, "{} rows", b.rows());
    }
    assert_eq!(n, 150);
}

#[test]
fn a_call_that_does_not_give_its_columns_is_refused() {
    let plan = PhysicalPlan::Expand {
        input: Box::new(values(vec![], &[vec![]])),
        carry: vec![],
        sets: vec![call(
            SetFunc::Series(TypeKind::Int4),
            vec![int(1), Expr::lit(Datum::Int8(2))],
            SqlType::INT4,
        )],
        ordinality: None,
        outer: false,
        on: None,
    };
    assert_eq!(plan.schema().unwrap_err().state, SqlState::DatatypeMismatch);
}

/// The rows of `jsonb_path_query` over documents and paths of a table.
fn found(rows: &[(Option<&str>, &str)]) -> PhysicalPlan {
    let read = |s: &str, ty| parse(s, ty, &Env::default()).unwrap();
    let rows: Vec<_> = (rows.iter())
        .map(|(doc, path)| {
            vec![
                doc.map_or(Datum::Null, |d| read(d, SqlType::JSONB)),
                read(path, SqlType::JSONPATH),
            ]
        })
        .collect();
    let schema = vec![
        Field::new("doc", SqlType::JSONB, true),
        Field::new("path", SqlType::JSONPATH, false),
    ];
    let args = vec![
        Expr::Column(0),
        Expr::Column(1),
        Expr::lit(read("{}", SqlType::JSONB)),
        Expr::lit(Datum::Bool(false)),
    ];
    PhysicalPlan::Expand {
        input: Box::new(values(schema, &rows)),
        carry: vec![],
        sets: vec![call(
            SetFunc::PathQuery { zoned: false },
            args,
            SqlType::JSONB,
        )],
        ordinality: None,
        outer: false,
        on: None,
    }
}

fn numbers(n: usize) -> String {
    let all: Vec<_> = (0..n).map(|i| i.to_string()).collect();
    format!("[{}]", all.join(","))
}

/// A path is read again when it is another one, and nothing of a row's
/// values is left to the next.
#[test]
fn each_row_has_the_values_of_its_own_path() {
    let long = numbers(5_000);
    let plan = found(&[
        (Some("[1, 2]"), "$[0]"),
        (Some("[3, 4]"), "$[1]"),
        (Some("[]"), "$[1]"),
        (None, "$[0]"),
        (Some(&long), "$[*]"),
        (Some("[5, 6]"), "$[0]"),
        (Some("[7, 8]"), "$[0]"),
    ]);
    let want = ["1", "4"].into_iter().map(String::from);
    let want = (want.chain((0..5_000).map(|i| i.to_string()))).chain(["5".into(), "7".into()]);
    let want: Vec<_> = want
        .map(|v| vec![parse(&v, SqlType::JSONB, &Env::default()).unwrap()])
        .collect();
    let got = run(&plan, &MemSource::new(), &MemoryBudget::new(1 << 30)).unwrap();
    assert_eq!(show(&got), show(&want));
}

/// Values are counted while they are given, no longer, and refused where
/// there is no room for them.
#[test]
fn the_values_of_a_path_are_counted() {
    let plan = found(&[(Some(&numbers(60_000)), "$[*]")]);
    let run = |most: usize| {
        let (src, budget) = (MemSource::new(), MemoryBudget::new(most));
        let cx = Context {
            env: Env {
                budget: Some(&budget),
                ..Env::default()
            },
            source: &src,
            interrupt: None,
        };
        let mut op = build(&plan, &budget).unwrap();
        let (mut out, mut n, mut peak) = (Batch::empty(), 0, 0);
        let done = loop {
            match op.next(&cx, &mut out) {
                Ok(true) => n += out.rows(),
                Ok(false) => break Ok(n),
                Err(e) => break Err(e.state),
            }
            peak = peak.max(budget.used());
        };
        let left = budget.used();
        drop((op, out));
        assert_eq!(budget.used(), 0);
        (done, peak, left)
    };
    let (done, peak, left) = run(1 << 30);
    assert_eq!(done, Ok(60_000));
    assert!(
        peak > left + (512 << 10),
        "{peak} at most, {left} at the end"
    );
    assert_eq!(run(peak / 2).0, Err(SqlState::OutOfMemory));
}

/// `unnest` and `generate_subscripts` of arrays of every kind of element, longer and shorter than
/// a batch, with nulls and without.
#[test]
fn an_array_of_every_kind_gives_its_elements() {
    let mut rng = Rng::new(17);
    // An array of `varchar` or `name` is one of `text` by itself.
    let own =
        |k: &TypeKind| k.array().is_some() && !matches!(k, TypeKind::Varchar | TypeKind::Name);
    for kind in TypeKind::ALL.into_iter().filter(own) {
        for (len, nulls) in [(3, false), (40, true), (2_500, false), (1_500, true)] {
            let items: Vec<Datum> = (0..len)
                .map(|i| match nulls && i % 3 == 1 {
                    true => Datum::Null,
                    false => value(&mut rng, kind),
                })
                .collect();
            let dim = Dim { len, lower: -2 };
            let of = SqlType::of(kind.array().unwrap());
            let given = array::<ExecError>(kind, &[dim], |i| Ok(items[i].clone())).unwrap();
            let given = Expr::lit(Datum::Array(given));
            let subscripts = |rest: &[Datum]| {
                let rest = rest.iter().cloned().map(Expr::lit);
                let args = std::iter::once(given.clone()).chain(rest).collect();
                call(SetFunc::Subscripts, args, SqlType::INT4)
            };
            assert_eq!(given.ty(&[]).unwrap(), of);
            let plan = PhysicalPlan::Expand {
                input: Box::new(values(vec![], &[vec![]])),
                carry: vec![],
                sets: vec![
                    call(SetFunc::Unnest, vec![given.clone()], SqlType::of(kind)),
                    subscripts(&[Datum::Int4(1)]),
                    subscripts(&[Datum::Int4(1), Datum::Bool(true)]),
                    subscripts(&[Datum::Int4(1), Datum::Bool(false)]),
                    // Dimensions it has not.
                    subscripts(&[Datum::Int4(0)]),
                    subscripts(&[Datum::Int4(2)]),
                ],
                ordinality: None,
                outer: false,
                on: None,
            };
            let got = run(&plan, &MemSource::new(), &MemoryBudget::new(1 << 30)).unwrap();
            let want: Vec<Vec<Datum>> = (0..len)
                .map(|i| {
                    let (up, down) = (Datum::Int4(i - 2), Datum::Int4(len - 3 - i));
                    let item = items[i as usize].clone();
                    vec![item, up.clone(), down, up, Datum::Null, Datum::Null]
                })
                .collect();
            assert_eq!(show(&got), show(&want), "{kind:?} {len}");
        }
    }
}

/// A call that fails as it begins comes after the rows of the calls before it.
#[test]
fn a_call_that_fails_to_begin_is_after_the_rows_before_it() {
    for (before, given) in [(1, 0), (3, 2)] {
        let schema = vec![Field::new("step", SqlType::INT4, true)];
        let mut rows = vec![vec![Datum::Int4(1)]; before - 1];
        rows.extend([vec![Datum::Int4(0)], vec![Datum::Int4(1)]]);
        let mut set = series(int(1), int(1));
        set.args.push(Expr::Column(0));
        let plan = PhysicalPlan::Expand {
            input: Box::new(values(schema, &rows)),
            carry: vec![0],
            sets: vec![set],
            ordinality: None,
            outer: false,
            on: None,
        };
        let (budget, source) = (MemoryBudget::new(1 << 20), MemSource::new());
        let cx = Context {
            env: Env::default(),
            source: &source,
            interrupt: None,
        };
        let mut op = build(&plan, &budget).unwrap();
        let mut out = Batch::empty();
        if given > 0 {
            assert!(op.next(&cx, &mut out).unwrap());
            assert_eq!(out.rows(), given);
        }
        let e = op.next(&cx, &mut out).unwrap_err();
        assert_eq!(e.message, "step size cannot equal zero");
    }
}
