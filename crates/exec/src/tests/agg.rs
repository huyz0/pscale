//! `HashAggregate` against a `BTreeMap` model (AC-67): random keys of every
//! executed type with nulls, groups past several table resizes, and the
//! same runs with the hash cut to two bits so that every probe collides.
//! The model groups by Postgres's equality (`-0 = 0`, `NaN = NaN`,
//! `1.0 = 1.00`, null with null) and keeps each group's first key.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use super::ops::{run, table};
use crate::error::{Result, SqlState};
use crate::expr::{AggExpr, AggFunc, BinaryOp, Expr};
use crate::memory::MemoryBudget;
use crate::ops::{Access, Context, HashAggregate, Scan, collect};
use crate::plan::{PhysicalPlan, TableRef};
use crate::scalar::eval::{Env, eval_row};
use crate::scalar::{numeric, ops};
use crate::testgen::source::MemSource;
use crate::testgen::{Rng, random_aggs, random_batch};
use crate::types::{Datum, Field, Numeric, SqlType, TypeKind, float8_cmp};

/// A key ordered by grouping equality.
#[derive(Clone, Debug)]
struct Key(Vec<Datum>);

fn key_cmp(a: &Datum, b: &Datum) -> Ordering {
    match (a, b) {
        (Datum::Null, Datum::Null) => Ordering::Equal,
        (Datum::Null, _) => Ordering::Less,
        (_, Datum::Null) => Ordering::Greater,
        (Datum::Float8(x), Datum::Float8(y)) => float8_cmp(*x, *y),
        _ => ops::cmp(a, b),
    }
}

impl PartialEq for Key {
    fn eq(&self, o: &Key) -> bool {
        self.cmp(o) == Ordering::Equal
    }
}
impl Eq for Key {}
impl PartialOrd for Key {
    fn partial_cmp(&self, o: &Key) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Key {
    fn cmp(&self, o: &Key) -> Ordering {
        self.0
            .iter()
            .zip(&o.0)
            .map(|(a, b)| key_cmp(a, b))
            .find(|o| o.is_ne())
            .unwrap_or(Ordering::Equal)
    }
}

/// The aggregate over a group's argument values in input order (nulls
/// included), written value by value from Postgres's definitions.
fn model_agg(a: &AggExpr, ty: SqlType, vals: &[Datum]) -> Result<Datum> {
    let live: Vec<&Datum> = vals.iter().filter(|d| !d.is_null()).collect();
    let int = |d: &Datum| -> i128 {
        match d {
            Datum::Int2(x) => i128::from(*x),
            Datum::Int4(x) => i128::from(*x),
            Datum::Int8(x) => i128::from(*x),
            _ => unreachable!(),
        }
    };
    Ok(match a.func {
        AggFunc::CountStar => Datum::Int8(vals.len() as i64),
        AggFunc::Count => Datum::Int8(live.len() as i64),
        _ if live.is_empty() => Datum::Null,
        AggFunc::Avg if matches!(live[0], Datum::Float4(_) | Datum::Float8(_)) => {
            // float8_accum, Youngs-Cramer, overflow only from finite input.
            let (mut n, mut sx, mut sxx) = (0.0f64, 0.0f64, 0.0f64);
            for d in &live {
                let x = match d {
                    Datum::Float4(x) => f64::from(*x),
                    Datum::Float8(x) => *x,
                    _ => unreachable!(),
                };
                let (n0, sx0) = (n, sx);
                n += 1.0;
                sx += x;
                if n0 > 0.0 {
                    let t = x * n - sx;
                    sxx += t * t / (n * n0);
                    if sx.is_infinite() || sxx.is_infinite() {
                        if !sx0.is_infinite() && !x.is_infinite() {
                            return Err(crate::scalar::ops::float_overflow());
                        }
                        sxx = f64::NAN;
                    }
                } else if x.is_nan() || x.is_infinite() {
                    sxx = f64::NAN;
                }
            }
            Datum::Float8(sx / n)
        }
        AggFunc::Sum | AggFunc::Avg => match live[0] {
            Datum::Float4(_) => {
                let mut s = -0.0;
                for d in &live {
                    let Datum::Float4(x) = d else { unreachable!() };
                    s = ops::float4_arith(BinaryOp::Add, s, *x)?;
                }
                Datum::Float4(s)
            }
            Datum::Float8(_) => {
                let mut s = 0.0;
                for (i, d) in live.iter().enumerate() {
                    let Datum::Float8(x) = d else { unreachable!() };
                    s = if i == 0 {
                        *x
                    } else {
                        ops::float_arith(BinaryOp::Add, s, *x)?
                    };
                }
                Datum::Float8(s)
            }
            Datum::Numeric(_) => {
                let mut s = Numeric::from_i64(0);
                for d in &live {
                    let Datum::Numeric(x) = d else { unreachable!() };
                    s = numeric::add(s, *x)?;
                }
                if a.func == AggFunc::Avg {
                    s = numeric::div(s, Numeric::from_i64(live.len() as i64))?;
                }
                Datum::Numeric(s)
            }
            _ => {
                let s: i128 = live.iter().map(|d| int(d)).sum();
                let n = Numeric {
                    mantissa: s,
                    scale: 0,
                };
                match (a.func, ty.kind) {
                    (AggFunc::Avg, _) => {
                        Datum::Numeric(numeric::div(n, Numeric::from_i64(live.len() as i64))?)
                    }
                    (_, TypeKind::Int8) => Datum::Int8(s as i64),
                    _ => Datum::Numeric(n),
                }
            }
        },
        AggFunc::Min | AggFunc::Max => {
            let mut best = live[0].clone();
            for d in &live[1..] {
                let o = ops::cmp(d, &best);
                if (a.func == AggFunc::Max && o.is_ge()) || (a.func == AggFunc::Min && o.is_le()) {
                    best = (*d).clone();
                }
            }
            best
        }
        AggFunc::BoolAnd => Datum::Bool(live.iter().all(|d| **d == Datum::Bool(true))),
        AggFunc::BoolOr => Datum::Bool(live.iter().any(|d| **d == Datum::Bool(true))),
        other => unreachable!("{other:?} is checked against Postgres alone"),
    })
}

fn model(
    rows: &[Vec<Datum>],
    keys: &[Expr],
    aggs: &[AggExpr],
    out: &[Field],
) -> Result<Vec<Vec<Datum>>> {
    let env = Env::default();
    let mut index: BTreeMap<Key, usize> = BTreeMap::new();
    let mut groups: Vec<(Vec<Datum>, Vec<&Vec<Datum>>)> = Vec::new();
    if keys.is_empty() {
        groups.push((vec![], vec![]));
    }
    for r in rows {
        let k: Vec<Datum> = keys
            .iter()
            .map(|e| eval_row(e, r, &env))
            .collect::<Result<_>>()?;
        let g = if keys.is_empty() {
            0
        } else {
            *index.entry(Key(k.clone())).or_insert_with(|| {
                groups.push((k, vec![]));
                groups.len() - 1
            })
        };
        groups[g].1.push(r);
    }
    groups
        .into_iter()
        .map(|(k, members)| {
            let mut row = k;
            for (i, a) in aggs.iter().enumerate() {
                let mut vals = Vec::new();
                for r in &members {
                    if let Some(f) = &a.filter
                        && eval_row(f, r, &env)? != Datum::Bool(true)
                    {
                        continue;
                    }
                    vals.push(match &a.arg {
                        Some(e) => eval_row(e, r, &env)?,
                        None => Datum::Bool(true),
                    });
                }
                if a.distinct {
                    // Each value once (by group-key equality), nulls dropped.
                    let mut seen = std::collections::BTreeSet::new();
                    vals.retain(|v| !v.is_null() && seen.insert(Key(vec![v.clone()])));
                }
                let arg_ty = a
                    .arg
                    .as_ref()
                    .map(|e| e.ty(&crate::testgen::schema()).unwrap());
                let _ = arg_ty;
                row.push(model_agg(a, out[keys.len() + i].ty, &vals)?);
            }
            Ok(row)
        })
        .collect()
}

pub(super) fn agg_plan(t: &TableRef, keys: &[Expr], aggs: &[AggExpr]) -> PhysicalPlan {
    PhysicalPlan::HashAggregate {
        input: Box::new(PhysicalPlan::SeqScan {
            table: t.clone(),
            projection: (0..t.columns.len()).collect(),
            filter: None,
        }),
        group_by: keys
            .iter()
            .enumerate()
            .map(|(i, e)| (e.clone(), format!("k{i}")))
            .collect(),
        aggs: aggs
            .iter()
            .enumerate()
            .map(|(i, a)| (a.clone(), format!("a{i}")))
            .collect(),
    }
}

fn same_rows(a: &[Vec<Datum>], b: &[Vec<Datum>]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            x.len() == y.len()
                && x.iter().zip(y).all(|(p, q)| match (p, q) {
                    (Datum::Float4(u), Datum::Float4(v)) => {
                        u.to_bits() == v.to_bits() || (u.is_nan() && v.is_nan())
                    }
                    (Datum::Float8(u), Datum::Float8(v)) => {
                        u.to_bits() == v.to_bits() || (u.is_nan() && v.is_nan())
                    }
                    _ => p == q,
                })
        })
}

#[test]
fn hash_aggregate_equals_the_btreemap_model() {
    for seed in 0..150 {
        let mut rng = Rng::new(seed);
        let n = match seed % 15 {
            0 => 0,
            1 => 6_000 + rng.below(2_000) as usize,
            _ => rng.below(300) as usize,
        };
        let (schema, batch) = random_batch(&mut rng, n);
        let rows: Vec<Vec<Datum>> = (0..n).map(|i| batch.row(i)).collect();
        let t = table(schema.clone());
        let mut src = MemSource::new();
        src.insert(&t, &rows).unwrap();
        let mut keys: Vec<Expr> = (0..rng.below(3))
            .map(|_| Expr::col(rng.below(schema.len() as u64) as usize))
            .collect();
        if seed % 15 == 1 {
            // Many groups: past several resizes of the table.
            keys = vec![Expr::col(2), Expr::col(4)];
        }
        if rng.chance(10) {
            keys.push(Expr::lit(Datum::Int4(1)));
        }
        let aggs = random_aggs(&mut rng, &schema);
        let plan = agg_plan(&t, &keys, &aggs);
        let out = plan.schema().unwrap();
        let want = model(&rows, &keys, &aggs, &out);
        let budget = MemoryBudget::new(1 << 30);
        let got = run(&plan, &src, &budget);
        let cx = Context {
            env: Env::default(),
            source: &src,
            interrupt: None,
        };
        let scan = Scan::new(
            t.clone(),
            Access::All,
            (0..schema.len()).collect(),
            None,
            schema.clone(),
        );
        let weak = HashAggregate::new(
            Box::new(scan),
            keys.clone(),
            aggs.clone(),
            out.clone(),
            &budget,
        )
        .unwrap()
        .with_hash_mask(3);
        let got_weak = collect(&mut { weak }, &cx);
        for g in [got, got_weak] {
            match (&want, g) {
                (Ok(w), Ok(g)) => assert!(
                    same_rows(w, &g),
                    "seed {seed}: {keys:?} {aggs:?}\nwant {w:?}\ngot  {g:?}"
                ),
                (Err(w), Err(g)) => assert_eq!(w.state, g.state, "seed {seed}"),
                (w, g) => panic!("seed {seed}: model {w:?}, operator {g:?}"),
            }
        }
        assert_eq!(
            budget.used(),
            0,
            "seed {seed}: the budget reads 0 once dropped"
        );
    }
}

/// Postgres's grouping equality on the values that need it.
#[test]
fn groups_follow_postgres_equality() {
    let schema = vec![
        Field::new("f", SqlType::FLOAT8, true),
        Field::new("n", SqlType::NUMERIC, true),
    ];
    let t = table(schema);
    let num = |m, s| {
        Datum::Numeric(Numeric {
            mantissa: m,
            scale: s,
        })
    };
    let rows = vec![
        vec![Datum::Float8(0.0), num(10, 1)],
        vec![Datum::Float8(-0.0), num(100, 2)],
        vec![Datum::Float8(f64::NAN), num(1, 0)],
        vec![Datum::Float8(-f64::NAN), Datum::Null],
        vec![Datum::Null, Datum::Null],
    ];
    let mut src = MemSource::new();
    src.insert(&t, &rows).unwrap();
    let count = AggExpr::new(AggFunc::CountStar, None);
    let budget = MemoryBudget::new(1 << 20);
    let by = |c| {
        run(
            &agg_plan(&t, &[Expr::col(c)], std::slice::from_ref(&count)),
            &src,
            &budget,
        )
        .unwrap()
    };
    let f = by(0);
    assert_eq!(f.len(), 3);
    assert_eq!(f[0][1], Datum::Int8(2));
    assert!(
        matches!(f[0][0], Datum::Float8(x) if x.to_bits() == 0),
        "first key kept"
    );
    assert_eq!(f[1][1], Datum::Int8(2));
    let n = by(1);
    assert_eq!(
        n,
        vec![
            vec![num(10, 1), Datum::Int8(3)],
            vec![Datum::Null, Datum::Int8(2)]
        ]
    );
}

#[test]
fn plain_aggregates_give_one_row_and_grouped_none_over_no_rows() {
    let t = table(vec![Field::new("i", SqlType::INT4, true)]);
    let mut src = MemSource::new();
    src.insert(&t, &[]).unwrap();
    let budget = MemoryBudget::new(1 << 20);
    let aggs = [
        AggExpr::new(AggFunc::CountStar, None),
        AggExpr::new(AggFunc::Sum, Some(Expr::col(0))),
    ];
    let plain = run(&agg_plan(&t, &[], &aggs), &src, &budget).unwrap();
    assert_eq!(plain, vec![vec![Datum::Int8(0), Datum::Null]]);
    let grouped = run(&agg_plan(&t, &[Expr::col(0)], &aggs), &src, &budget).unwrap();
    assert!(grouped.is_empty());
    // DISTINCT: no aggregates.
    src = MemSource::new();
    src.insert(
        &t,
        &[
            vec![Datum::Int4(1)],
            vec![Datum::Int4(1)],
            vec![Datum::Null],
        ],
    )
    .unwrap();
    let d = run(&agg_plan(&t, &[Expr::col(0)], &[]), &src, &budget).unwrap();
    assert_eq!(d, vec![vec![Datum::Int4(1)], vec![Datum::Null]]);
}

#[test]
fn a_group_table_past_its_budget_fails_with_53200() {
    let t = table(vec![Field::new("i", SqlType::INT4, false)]);
    let rows: Vec<Vec<Datum>> = (0..20_000).map(|i| vec![Datum::Int4(i)]).collect();
    let mut src = MemSource::new();
    src.insert(&t, &rows).unwrap();
    let plan = agg_plan(
        &t,
        &[Expr::col(0)],
        &[AggExpr::new(AggFunc::CountStar, None)],
    );
    let budget = MemoryBudget::new(64 * 1024);
    let err = run(&plan, &src, &budget).unwrap_err();
    assert_eq!(err.state, SqlState::OutOfMemory);
    assert_eq!(budget.used(), 0);
    let big = MemoryBudget::new(8 << 20);
    assert_eq!(run(&plan, &src, &big).unwrap().len(), 20_000);
}

#[test]
fn a_distinct_aggregate_without_an_argument_is_refused_before_rows() {
    let t = table(vec![Field::new("b", SqlType::BOOL, true)]);
    let mut src = MemSource::new();
    src.insert(&t, &[]).unwrap();
    let budget = MemoryBudget::new(1 << 20);
    let mut a = AggExpr::new(AggFunc::CountStar, None);
    a.distinct = true;
    let err = run(&agg_plan(&t, &[], &[a]), &src, &budget).unwrap_err();
    assert_eq!(err.state, SqlState::FeatureNotSupported);
}

/// One group, many distinct values: the `DISTINCT` set is charged, so it
/// fails with `53200` where the plain aggregate alone would fit.
#[test]
fn a_distinct_set_past_its_budget_fails_with_53200() {
    let t = table(vec![Field::new("i", SqlType::INT4, false)]);
    let rows: Vec<Vec<Datum>> = (0..20_000).map(|i| vec![Datum::Int4(i)]).collect();
    let mut src = MemSource::new();
    src.insert(&t, &rows).unwrap();
    let mut a = AggExpr::new(AggFunc::Count, Some(Expr::col(0)));
    a.distinct = true;
    let plan = agg_plan(&t, &[], &[a]);
    let plain = agg_plan(&t, &[], &[AggExpr::new(AggFunc::Count, Some(Expr::col(0)))]);
    let budget = MemoryBudget::new(64 * 1024);
    assert_eq!(
        run(&plain, &src, &budget).unwrap(),
        vec![vec![Datum::Int8(20_000)]]
    );
    let err = run(&plan, &src, &budget).unwrap_err();
    assert_eq!(err.state, SqlState::OutOfMemory);
    assert_eq!(budget.used(), 0);
    let big = MemoryBudget::new(8 << 20);
    assert_eq!(
        run(&plan, &src, &big).unwrap(),
        vec![vec![Datum::Int8(20_000)]]
    );
}
