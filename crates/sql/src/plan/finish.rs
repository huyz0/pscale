//! The last planning pass: every expression of the plan gets its `IN` lists lowered as
//! Postgres's parser lowers them, then is constant-folded as `eval_const_expressions` folds
//! it, over the schema it is evaluated against. A fold that fails (`1 / 0`) fails planning,
//! as it does in Postgres, even when no row would reach it.

use pscale_exec::expr::Expr as X;
use pscale_exec::plan::PhysicalPlan as P;
use pscale_exec::types::{Datum, Field};

use super::lower::from_exec;
use crate::error::SqlResult;

fn fold(e: &mut X, input: &[Field]) -> SqlResult<()> {
    *e = e.lower_in_lists().fold(input).map_err(from_exec)?;
    Ok(())
}

fn fold_opt(e: &mut Option<X>, input: &[Field]) -> SqlResult<()> {
    e.as_mut().map_or(Ok(()), |e| fold(e, input))
}

fn fold_named(es: &mut [(X, String)], input: &[Field]) -> SqlResult<()> {
    es.iter_mut().try_for_each(|(e, _)| fold(e, input))
}

fn schema(p: &P) -> SqlResult<Vec<Field>> {
    p.schema().map_err(from_exec)
}

/// Whether `e` folded to a constant that keeps no row: `false` or null.
fn never(e: &X) -> bool {
    matches!(
        e,
        X::Literal {
            value: Datum::Bool(false) | Datum::Null,
            ..
        }
    )
}

/// Lowers and folds every expression of `p`, inputs first; a scan or filter whose predicate
/// folds to `false` or null becomes an empty `VALUES`, which reads nothing.
pub(crate) fn finish(p: &mut P) -> SqlResult<()> {
    fold_node(p)?;
    let empty = match p {
        P::SeqScan {
            filter: Some(f), ..
        }
        | P::IndexScan {
            filter: Some(f), ..
        }
        | P::PkGet {
            filter: Some(f), ..
        }
        | P::Filter { predicate: f, .. } => never(f),
        _ => false,
    };
    if empty {
        *p = P::Values {
            schema: schema(p)?,
            rows: Vec::new(),
        };
    }
    Ok(())
}

fn fold_node(p: &mut P) -> SqlResult<()> {
    match p {
        P::Values { rows, .. } => rows.iter_mut().flatten().try_for_each(|e| fold(e, &[])),
        P::SeqScan { table, filter, .. } => fold_opt(filter, &table.columns),
        P::IndexScan {
            table,
            lo,
            hi,
            filter,
            ..
        } => {
            for b in lo.iter_mut().chain(hi.iter_mut()) {
                b.values.iter_mut().try_for_each(|e| fold(e, &[]))?;
            }
            fold_opt(filter, &table.columns)
        }
        P::PkGet {
            table, key, filter, ..
        } => {
            key.iter_mut().try_for_each(|e| fold(e, &[]))?;
            fold_opt(filter, &table.columns)
        }
        P::Filter { input, predicate } => {
            finish(input)?;
            fold(predicate, &schema(input)?)
        }
        P::Project { input, exprs } => {
            finish(input)?;
            fold_named(exprs, &schema(input)?)
        }
        P::HashAggregate {
            input,
            group_by,
            aggs,
        } => {
            finish(input)?;
            let s = schema(input)?;
            fold_named(group_by, &s)?;
            for (a, _) in aggs {
                fold_opt(&mut a.arg, &s)?;
                fold_opt(&mut a.filter, &s)?;
            }
            Ok(())
        }
        P::Sort { input, keys } => {
            finish(input)?;
            let s = schema(input)?;
            keys.iter_mut().try_for_each(|k| fold(&mut k.expr, &s))
        }
        P::Limit {
            input,
            limit,
            offset,
        } => {
            finish(input)?;
            fold_opt(limit, &[])?;
            fold_opt(offset, &[])
        }
        P::HashJoin {
            left,
            right,
            keys,
            residual,
            ..
        } => {
            finish(left)?;
            finish(right)?;
            let (l, r) = (schema(left)?, schema(right)?);
            for (lk, rk) in keys {
                fold(lk, &l)?;
                fold(rk, &r)?;
            }
            fold_opt(residual, &[l, r].concat())
        }
        P::NestedLoopJoin {
            left,
            right,
            predicate,
            ..
        } => {
            finish(left)?;
            finish(right)?;
            fold_opt(predicate, &[schema(left)?, schema(right)?].concat())
        }
        P::Insert {
            table,
            source,
            returning,
            ..
        }
        | P::Delete {
            table,
            source,
            returning,
        } => {
            finish(source)?;
            fold_named(returning, &table.columns)
        }
        P::Update {
            table,
            assignments,
            source,
            returning,
        } => {
            finish(source)?;
            let s = schema(source)?;
            assignments.iter_mut().try_for_each(|(_, e)| fold(e, &s))?;
            fold_named(returning, &table.columns)
        }
        other => Err(crate::error::SqlError::internal(&format!(
            "finishing an unknown plan node {other:?}"
        ))),
    }
}
