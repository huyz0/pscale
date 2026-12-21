//! The reference evaluator's grouping and aggregates, as Postgres's transition functions
//! compute them.

use std::cmp::Ordering;

use pscale_exec::ExecError;
use pscale_exec::expr::{AggExpr, AggFunc, BinaryOp, Expr};
use pscale_exec::plan::PhysicalPlan as P;
use pscale_exec::scalar::{numeric, ops};
use pscale_exec::types::{Datum, SqlType, TypeKind};

use super::{Eval, Result, fail, same, truthy};

impl Eval<'_, '_> {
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
        let mut out = Vec::new();
        for (key, members) in groups {
            let mut row = key;
            for (a, _) in aggs {
                row.push(self.agg(a, a.ty(&schema)?, &members)?);
            }
            out.push(row);
        }
        Ok(out)
    }

    fn agg(&self, a: &AggExpr, ty: SqlType, rows: &[Vec<Datum>]) -> Result<Datum> {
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
                let want = if a.func == AggFunc::Min {
                    Ordering::Less
                } else {
                    Ordering::Greater
                };
                let mut best = vals[0].clone();
                for v in &vals[1..] {
                    if ops::cmp(v, &best) == want {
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
                    sum = ops::binary(BinaryOp::Add, &sum, &ops::cast(v, acc_ty, &self.env)?)?;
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
            _ => {
                return Err(
                    ExecError::unsupported("this aggregate in the reference evaluator").into(),
                );
            }
        })
    }
}
