//! Aggregates that each group makes a part of.

use pscale_exec::expr::{AggExpr, AggFunc, BinaryOp, Expr as X};
use pscale_exec::ops::merges;
use pscale_exec::plan::PhysicalPlan as P;
use pscale_exec::types::{Field, SqlType, TypeKind};

use super::boxed;

/// An aggregation in two steps: of the rows of each group, and of what comes of that.
pub(super) struct Parts {
    first: Vec<(AggExpr, String)>,
    /// How the second step makes each aggregate of the first's results, which it numbers from 0.
    last: Vec<Last>,
    /// The types and names that the whole gives.
    fields: Vec<Field>,
}

enum Last {
    /// By this function, of this one.
    One(AggFunc, usize),
    /// The sum of one by the sum of another.
    Mean(usize),
}

/// The two steps of `aggs`, if what they give is exactly what one gives.
pub(super) fn in_parts(
    input: &P,
    group_by: &[(X, String)],
    aggs: &[(AggExpr, String)],
) -> Option<Parts> {
    let over = input.schema().ok()?;
    let mut first: Vec<(AggExpr, String)> = Vec::new();
    let mut last = Vec::new();
    for (a, name) in aggs {
        let ty = a.arg.as_ref().map(|e| e.ty(&over)).transpose().ok()?;
        let kind = ty.map(|t| t.kind);
        // Of these a value that comes again says nothing new.
        let once = a.distinct && !matches!(a.func, AggFunc::Min | AggFunc::Max);
        let all = AggExpr {
            distinct: once,
            ..a.clone()
        };
        if !a.order.is_empty() || !merges(&all, kind) {
            return None;
        }
        let at = first.len();
        last.push(match a.func {
            AggFunc::CountStar | AggFunc::Count => Last::One(AggFunc::Sum, at),
            AggFunc::Sum => Last::One(AggFunc::Sum, at),
            AggFunc::Avg => Last::Mean(at),
            AggFunc::Min
            | AggFunc::Max
            | AggFunc::BoolAnd
            | AggFunc::BoolOr
            | AggFunc::BitAnd
            | AggFunc::BitOr
            | AggFunc::BitXor => Last::One(a.func, at),
            _ => return None,
        });
        if a.func == AggFunc::Avg {
            let of = |func| AggExpr { func, ..a.clone() };
            first.push((of(AggFunc::Sum), name.clone()));
            first.push((of(AggFunc::Count), name.clone()));
        } else {
            first.push((a.clone(), name.clone()));
        }
    }
    let all = P::HashAggregate {
        input: boxed(P::Values {
            schema: over,
            rows: Vec::new(),
        }),
        group_by: group_by.to_vec(),
        aggs: aggs.to_vec(),
    };
    Some(Parts {
        first,
        last,
        fields: all.schema().ok()?,
    })
}

impl Parts {
    pub(super) fn first(&self, input: P, group_by: Vec<(X, String)>) -> P {
        P::HashAggregate {
            input: boxed(input),
            group_by,
            aggs: self.first.clone(),
        }
    }

    /// The second step over the rows of the first.
    pub(super) fn last(self, input: P, group_by: Vec<(X, String)>) -> P {
        let keys = group_by.len();
        let of = |func, at: usize| AggExpr::new(func, Some(X::Column(keys + at)));
        let mut aggs = Vec::new();
        let mut exprs: Vec<(X, String)> = Vec::new();
        for (i, f) in self.fields.iter().enumerate() {
            let e = match i.checked_sub(keys).map(|i| &self.last[i]) {
                None => X::Column(i),
                Some(last) => {
                    let next = X::Column(keys + aggs.len());
                    match last {
                        Last::One(func, at) => {
                            aggs.push((of(*func, *at), f.name.clone()));
                            // The sum of `int8`s is a `numeric`.
                            match func {
                                AggFunc::Sum if f.ty.kind == TypeKind::Int8 => next.cast(f.ty),
                                _ => next,
                            }
                        }
                        Last::Mean(at) => {
                            aggs.push((of(AggFunc::Sum, *at), f.name.clone()));
                            aggs.push((of(AggFunc::Sum, at + 1), f.name.clone()));
                            let count = X::Column(keys + aggs.len() - 1);
                            next.cast(numeric())
                                .binary(BinaryOp::Div, count.cast(numeric()))
                        }
                    }
                }
            };
            exprs.push((e, f.name.clone()));
        }
        let group_by = group_by.into_iter().enumerate();
        P::Project {
            input: boxed(P::HashAggregate {
                input: boxed(input),
                group_by: group_by.map(|(i, (_, n))| (X::Column(i), n)).collect(),
                aggs,
            }),
            exprs,
        }
    }
}

fn numeric() -> SqlType {
    SqlType::of(TypeKind::Numeric)
}
