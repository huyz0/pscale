//! Random aggregates.

use super::Rng;
use crate::expr::{AggExpr, AggFunc, BinaryOp, Expr, Regr};
use crate::plan::SortKey;
use crate::types::{Datum, Field, SqlType, TypeKind};

/// One to four random aggregates over [`super::schema`]'s columns, a quarter
/// with a `FILTER` on a boolean column, a fifth of those with an argument
/// `DISTINCT`.
pub fn random_aggs(rng: &mut Rng, schema: &[Field]) -> Vec<AggExpr> {
    let col = |rng: &mut Rng, kinds: &[TypeKind]| {
        let cs: Vec<usize> = (0..schema.len())
            .filter(|&i| kinds.contains(&schema[i].ty.kind))
            .collect();
        Expr::col(rng.pick(&cs))
    };
    use TypeKind as T;
    let nums = [T::Int2, T::Int4, T::Int8, T::Float4, T::Float8, T::Numeric];
    let ordered = [
        T::Int2,
        T::Int4,
        T::Int8,
        T::Float8,
        T::Numeric,
        T::Text,
        T::Date,
        T::Float4,
        T::Bpchar,
        T::Oid,
    ];
    (0..1 + rng.below(4))
        .map(|_| {
            let mut a = match rng.below(7) {
                0 => AggExpr::new(AggFunc::CountStar, None),
                1 => AggExpr::new(AggFunc::Count, Some(col(rng, &ordered))),
                2 => AggExpr::new(AggFunc::Sum, Some(col(rng, &nums))),
                3 => AggExpr::new(
                    AggFunc::Avg,
                    Some(col(rng, &[T::Int2, T::Int4, T::Int8, T::Numeric])),
                ),
                4 => AggExpr::new(AggFunc::Min, Some(col(rng, &ordered))),
                5 => AggExpr::new(AggFunc::Max, Some(col(rng, &ordered))),
                _ => AggExpr::new(
                    if rng.chance(2) {
                        AggFunc::BoolAnd
                    } else {
                        AggFunc::BoolOr
                    },
                    Some(col(rng, &[T::Bool])),
                ),
            };
            if rng.chance(4) {
                a.filter = Some(col(rng, &[T::Bool]));
            }
            if a.arg.is_some() && rng.chance(5) {
                a.distinct = true;
            }
            a
        })
        .collect()
}

/// Random aggregates of the statistics, bit and `any_value` kinds over
/// random columns.
pub fn random_spreads(rng: &mut Rng, schema: &[Field]) -> Vec<AggExpr> {
    use {AggFunc as F, TypeKind as T};
    let col = |rng: &mut Rng, kinds: &[TypeKind]| {
        let of = |i: &usize| kinds.is_empty() || kinds.contains(&schema[*i].ty.kind);
        let cs: Vec<usize> = (0..schema.len()).filter(of).collect();
        Expr::col(rng.pick(&cs))
    };
    let ints = [T::Int2, T::Int4, T::Int8];
    let nums = [ints.as_slice(), &[T::Float4, T::Float8, T::Numeric]].concat();
    let spreads = [F::VarPop, F::VarSamp, F::StddevPop, F::StddevSamp];
    (0..rng.below(4))
        .map(|_| {
            let mut a = match rng.below(7) {
                6 => AggExpr::new(rng.pick(&[F::Sum, F::Avg]), Some(col(rng, &[T::Interval]))),
                0 => AggExpr::new(
                    rng.pick(&[F::BitAnd, F::BitOr, F::BitXor]),
                    Some(col(rng, &ints)),
                ),
                1 => AggExpr::new(F::AnyValue, Some(col(rng, &[]))),
                2 | 3 => {
                    let (y, x) = (col(rng, &[T::Float8]), col(rng, &[T::Float8]));
                    // Half of the pairs lie on a line, for the results that are exact.
                    let two = Expr::lit(Datum::Float8(2.0));
                    let y = match rng.chance(2) {
                        true => y,
                        false => x.clone().binary(BinaryOp::Mul, two),
                    };
                    AggExpr::regr(rng.pick(&Regr::ALL), y, x)
                }
                _ => AggExpr::new(rng.pick(&spreads), Some(col(rng, &nums))),
            };
            if rng.chance(4) {
                a.filter = Some(col(rng, &[T::Bool]));
            }
            a.distinct = a.second.is_none() && a.func != F::AnyValue && rng.chance(6);
            a
        })
        .collect()
}

/// One to three random aggregates that take a group's values in an order, or give them all. The
/// arguments are keys too, so that rows that tie are alike.
pub fn random_ordered(rng: &mut Rng, schema: &[Field]) -> Vec<AggExpr> {
    use {AggFunc as F, TypeKind as T};
    let col = |rng: &mut Rng, kinds: &[TypeKind]| {
        // Of these, equal values may be shown in two ways.
        let twofold = [T::Float4, T::Float8, T::Numeric, T::Interval];
        let of = |i: &usize| match kinds {
            [] => !twofold.contains(&schema[*i].ty.kind),
            _ => kinds.contains(&schema[*i].ty.kind),
        };
        let cs: Vec<usize> = (0..schema.len()).filter(of).collect();
        Expr::col(rng.pick(&cs))
    };
    let strings = |rng: &mut Rng| {
        let kind = rng.pick(&[T::Text, T::Bytea]);
        let given = match kind {
            T::Text => Datum::Text(", ".into()),
            _ => Datum::Bytea([0, 255].into()),
        };
        let other = match rng.below(4) {
            0 => col(rng, &[kind]),
            1 => Expr::null(SqlType::of(kind)),
            _ => Expr::lit(given),
        };
        AggExpr {
            second: Some(other),
            ..AggExpr::new(F::StringAgg, Some(col(rng, &[kind])))
        }
    };
    (0..1 + rng.below(3))
        .map(|_| {
            let mut a = match rng.below(8) {
                0..=3 => AggExpr::new(F::ArrayAgg, Some(col(rng, &[]))),
                4 | 5 => strings(rng),
                6 => AggExpr::new(
                    rng.pick(&[F::Sum, F::Avg]),
                    Some(col(rng, &[T::Float8, T::Float4])),
                ),
                _ => AggExpr::new(F::AnyValue, Some(col(rng, &[]))),
            };
            let args: Vec<Expr> = a.arg.iter().chain(&a.second).cloned().collect();
            a.distinct = a.func != F::Sum && a.func != F::Avg && rng.chance(3);
            let mut keys = Vec::new();
            if !a.distinct {
                keys.extend(
                    (0..rng.below(3)).map(|_| Expr::col(rng.below(schema.len() as u64) as usize)),
                );
            }
            keys.extend(args);
            if a.distinct && rng.chance(2) {
                keys.truncate(rng.below(2) as usize);
            }
            let keys = keys.into_iter().map(|expr| SortKey {
                expr,
                descending: rng.chance(3),
                nulls_first: rng.chance(3),
            });
            a.order = keys.collect();
            if rng.chance(4) {
                a.filter = Some(col(rng, &[T::Bool]));
            }
            a
        })
        .collect()
}
