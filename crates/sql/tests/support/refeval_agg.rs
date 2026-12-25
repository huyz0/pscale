//! The reference evaluator's grouping and aggregates, as Postgres's transition functions
//! compute them.

use std::cmp::Ordering;

use pscale_exec::error::{ExecError, SqlState};
use pscale_exec::expr::{AggExpr, AggFunc, BinaryOp, Expr, Func};
use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::run_query;
use pscale_exec::plan::{PhysicalPlan as P, Query, SortKey};
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::{numeric, ops};
use pscale_exec::testgen::source::MemSource;
use pscale_exec::types::{Datum, Field, SqlType, TypeKind};

use super::{Eval, Result, fail, order, same, truthy};

/// 2026-12-22 12:00 UTC, after every date the corpus compares with now.
#[allow(dead_code, reason = "some test files run nothing that reads it")]
pub const NOW: i64 = (9_852 * 24 + 12) * 3_600_000_000;

impl Eval<'_, '_> {
    pub(super) fn sort(&self, rows: Vec<Vec<Datum>>, keys: &[SortKey]) -> Result<Vec<Vec<Datum>>> {
        let mut keyed: Vec<(Vec<Datum>, Vec<Datum>)> = rows
            .into_iter()
            .map(|r| {
                let k = keys
                    .iter()
                    .map(|k| self.eval(&k.expr, &r))
                    .collect::<Result<_>>()?;
                Ok((k, r))
            })
            .collect::<Result<_>>()?;
        keyed.sort_by(|(a, _), (b, _)| {
            keys.iter()
                .zip(a.iter().zip(b))
                .map(|(k, (x, y))| order(x, y, k.descending, k.nulls_first))
                .find(|o| *o != Ordering::Equal)
                .unwrap_or(Ordering::Equal)
        });
        Ok(keyed.into_iter().map(|(_, r)| r).collect())
    }

    pub(super) fn aggregate(
        &self,
        input: &P,
        rows: Vec<Vec<Datum>>,
        group_by: &[(Expr, String)],
        aggs: &[(AggExpr, String)],
    ) -> Result<Vec<Vec<Datum>>> {
        let schema = input.schema()?;
        let mut groups: Vec<(Vec<Datum>, Vec<Vec<Datum>>)> = Vec::new();
        for r in rows {
            let key: Vec<Datum> = group_by
                .iter()
                .map(|(e, _)| self.eval(e, &r))
                .collect::<Result<_>>()?;
            match groups.iter_mut().find(|(k, _)| same(k, &key)) {
                Some((_, members)) => members.push(r),
                None => groups.push((key, vec![r])),
            }
        }
        if group_by.is_empty() && groups.is_empty() {
            groups.push((Vec::new(), Vec::new()));
        }
        let keys = group_by.iter();
        let keys = keys.map(|(e, _)| Ok(Field::new("k", e.ty(&schema)?, true)));
        let keys = keys.collect::<Result<Vec<Field>>>()?;
        let mut out = Vec::new();
        for (key, members) in groups {
            let mut row = key.clone();
            for (a, _) in aggs {
                row.push(self.agg(a, &schema, &members, (&keys, &key))?);
            }
            out.push(row);
        }
        Ok(out)
    }

    pub(super) fn agg(
        &self,
        a: &AggExpr,
        input: &[Field],
        rows: &[Vec<Datum>],
        key: (&[Field], &[Datum]),
    ) -> Result<Datum> {
        let ty = a.ty(input)?;
        use AggFunc as F;
        if !matches!(
            a.func,
            F::Count | F::CountStar | F::Sum | F::Avg | F::Min | F::Max | F::BoolAnd | F::BoolOr
        ) || !a.order.is_empty()
            || (ty.kind == TypeKind::Interval && matches!(a.func, F::Sum | F::Avg))
        {
            return self.executed(a, input, rows, key);
        }
        let mut vals: Vec<Datum> = Vec::new();
        let mut count_star = 0_i64;
        for r in rows {
            if !self.keep(a.filter.as_ref(), r)? {
                continue;
            }
            count_star += 1;
            if let Some(e) = &a.arg {
                let v = self.eval(e, r)?;
                if !v.is_null()
                    && !(a.distinct
                        && vals
                            .iter()
                            .any(|w| same(std::slice::from_ref(w), std::slice::from_ref(&v))))
                {
                    vals.push(v);
                }
            }
        }
        if a.func == AggFunc::CountStar {
            return Ok(Datum::Int8(count_star));
        }
        if a.func == AggFunc::Count {
            return Ok(Datum::Int8(vals.len() as i64));
        }
        if vals.is_empty() {
            return Ok(Datum::Null);
        }
        Ok(match a.func {
            AggFunc::Min | AggFunc::Max => {
                // Of equal ones the last (`numeric_smaller`): 1.5 and 1.50 are.
                let worse = if a.func == AggFunc::Min {
                    Ordering::Greater
                } else {
                    Ordering::Less
                };
                let mut best = vals[0].clone();
                for v in &vals[1..] {
                    if !ty.kind.is_comparable() {
                        let message = "could not identify a comparison function for type json";
                        return Err(ExecError::new(SqlState::UndefinedFunction, message).into());
                    }
                    if ops::cmp(v, &best) != worse {
                        best = v.clone();
                    }
                }
                best
            }
            AggFunc::BoolAnd => Datum::Bool(vals.iter().all(truthy)),
            AggFunc::BoolOr => Datum::Bool(vals.iter().any(truthy)),
            AggFunc::Sum | AggFunc::Avg => {
                // The sum in the result's kind (int8 for smaller integers, numeric for int8),
                // as Postgres's transition functions keep it.
                let acc_ty = match (a.func, ty.kind) {
                    (AggFunc::Avg, TypeKind::Numeric) => SqlType::NUMERIC,
                    (AggFunc::Avg, _) => SqlType::FLOAT8,
                    _ => ty,
                };
                // A float avg also keeps the sum of squares (`float8_accum`), whose overflow
                // from finite values fails even though the average would not.
                if a.func == AggFunc::Avg && acc_ty == SqlType::FLOAT8 {
                    let mut sq = 0.0_f64;
                    for v in &vals {
                        let Datum::Float8(x) = ops::cast(v, acc_ty, &self.env)? else {
                            unreachable!("cast to float8")
                        };
                        let next = sq + x * x;
                        if next.is_infinite() && !sq.is_infinite() && !x.is_infinite() {
                            return Err(fail("22003", "value out of range: overflow"));
                        }
                        sq = next;
                    }
                }
                let mut sum = ops::cast(&vals[0], acc_ty, &self.env)?;
                for v in &vals[1..] {
                    let v = ops::cast(v, acc_ty, &self.env)?;
                    sum = match acc_ty.kind {
                        // `cash_pl`.
                        TypeKind::Money => {
                            let add = Func::by_oid(894).expect("in the table");
                            add.call(&[sum, v], &self.env)?
                        }
                        _ => ops::binary(BinaryOp::Add, &sum, &v)?,
                    };
                }
                if a.func == AggFunc::Sum {
                    sum
                } else {
                    let n = vals.len() as i64;
                    match sum {
                        Datum::Numeric(s) => {
                            let c = ops::cast(&Datum::Int8(n), SqlType::NUMERIC, &self.env)?;
                            let Datum::Numeric(c) = c else { unreachable!() };
                            Datum::Numeric(numeric::div(s, c)?)
                        }
                        Datum::Float8(s) => Datum::Float8(s / n as f64),
                        other => {
                            return Err(
                                ExecError::unsupported(format!("avg over {other:?}")).into()
                            );
                        }
                    }
                }
            }
            AggFunc::CountStar | AggFunc::Count => unreachable!("returned above"),
            _ => unreachable!("run by the executor"),
        })
    }

    /// The executor's own aggregate over the group's arguments: what the plan gives it is
    /// checked here, and its arithmetic against Postgres's recorded results.
    fn executed(
        &self,
        a: &AggExpr,
        input: &[Field],
        rows: &[Vec<Datum>],
        key: (&[Field], &[Datum]),
    ) -> Result<Datum> {
        let args: Vec<&Expr> = a
            .arg
            .iter()
            .chain(&a.second)
            .chain(a.order.iter().map(|k| &k.expr))
            .collect();
        let fields = args.iter().map(|e| {
            let ty = e.ty(input)?;
            // A value that is an array of `varchar` says it is one of `text`.
            let ty = match ty.kind == TypeKind::Varchar.array().unwrap_or(ty.kind) {
                true => TypeKind::Text.array().map_or(ty, SqlType::of),
                false => ty,
            };
            Ok(Field::new("x", ty, true))
        });
        let schema = fields.collect::<Result<Vec<Field>>>()?;
        let mut values = Vec::new();
        for r in rows {
            if self.keep(a.filter.as_ref(), r)? {
                let row = args.iter().zip(&schema).map(|(e, f)| {
                    let v = self.eval(e, r)?;
                    Ok(if v.is_null() {
                        Expr::null(f.ty)
                    } else {
                        Expr::lit(v)
                    })
                });
                values.push(row.collect::<Result<Vec<Expr>>>()?);
            }
        }
        let mut over = AggExpr::new(a.func, Some(Expr::col(0)));
        over.second = a.second.as_ref().map(|_| Expr::col(1));
        over.distinct = a.distinct;
        // The group's keys are gone by then: what a direct argument is for them.
        let direct = a.direct.iter().map(|e| {
            let ty = e.ty(key.0)?;
            Ok(match self.eval(e, key.1)? {
                Datum::Null => Expr::null(ty),
                d => Expr::lit(d),
            })
        });
        over.direct = direct.collect::<Result<_>>()?;
        // A key that is an argument is the argument's column.
        let column = |e: &Expr| args.iter().position(|a| *a == e).unwrap_or(0);
        let keys = a.order.iter().map(|k| SortKey {
            expr: Expr::col(column(&k.expr)),
            ..k.clone()
        });
        over.order = keys.collect();
        let plan = P::HashAggregate {
            input: Box::new(P::Values {
                schema,
                rows: values,
            }),
            group_by: vec![],
            aggs: vec![(over, "a".into())],
        };
        let q = Query {
            init: vec![],
            root: plan,
        };
        let budget = MemoryBudget::new(1 << 24);
        let mut rows = run_query(&q, &budget, Env::default(), &MemSource::new())?;
        Ok(rows.remove(0).remove(0))
    }
}
