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

/// Runs before access paths and join methods are chosen, so it meets only the nodes building
/// emits: no index scan, point get or hash join yet.
///
/// Lowers and folds every expression of `p`, inputs first; a scan or filter whose predicate
/// folds to `false` or null becomes an empty `VALUES`, which reads nothing.
pub(crate) fn finish(p: &mut P) -> SqlResult<()> {
    finish_in(p, false)
}

/// `finish` under a restriction folded to `false` or null when `gated`: a LIMIT below a filter
/// is a subquery Postgres plans separately, and it plans none under a constant-false
/// restriction (`relation_excluded_by_constraints`), so nothing in it is folded; everything
/// of this query level still is.
fn finish_in(p: &mut P, gated: bool) -> SqlResult<()> {
    if gated && matches!(p, P::Limit { .. }) {
        *p = P::Values {
            schema: schema(p)?,
            rows: Vec::new(),
        };
        return Ok(());
    }
    fold_node(p, gated)?;
    let empty = match p {
        P::SeqScan {
            filter: Some(f), ..
        } => never(f),
        // A generic plan keeps the filter over an input with parameters, so that their
        // expressions are still hoisted and raise at execution start, as the literals they
        // stand for raise when planned; the executor reads no input under a false filter.
        P::Filter {
            predicate: f,
            input,
        } => never(f) && !holds_param(input),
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

/// Whether `p` or its inputs hold a parameter.
fn holds_param(p: &P) -> bool {
    p.exprs().iter().any(|e| {
        let mut found = false;
        e.visit(&mut |x| found |= matches!(x, X::Param { .. }));
        found
    }) || p.children().into_iter().any(holds_param)
}

fn fold_node(p: &mut P, gated: bool) -> SqlResult<()> {
    match p {
        P::Values { rows, .. } => rows.iter_mut().flatten().try_for_each(|e| fold(e, &[])),
        P::SeqScan { table, filter, .. } => fold_opt(filter, &table.columns),
        // The predicate first: one that folds to `false` or null gates the subqueries below.
        P::Filter { input, predicate } => {
            fold(predicate, &schema(input)?)?;
            let gated = gated || never(predicate);
            finish_in(input, gated)
        }
        P::Project { input, exprs } => {
            finish_in(input, gated)?;
            fold_named(exprs, &schema(input)?)
        }
        P::HashAggregate {
            input,
            group_by,
            aggs,
        } => {
            finish_in(input, gated)?;
            let s = schema(input)?;
            fold_named(group_by, &s)?;
            for (a, _) in aggs {
                fold_opt(&mut a.arg, &s)?;
                fold_opt(&mut a.filter, &s)?;
            }
            Ok(())
        }
        P::Sort { input, keys } => {
            finish_in(input, gated)?;
            let s = schema(input)?;
            keys.iter_mut().try_for_each(|k| fold(&mut k.expr, &s))
        }
        P::Limit {
            input,
            limit,
            offset,
        } => {
            finish_in(input, gated)?;
            fold_opt(limit, &[])?;
            fold_opt(offset, &[])
        }
        P::NestedLoopJoin {
            left,
            right,
            predicate,
            ..
        } => {
            // A constant-false restriction above a join is a gating qual, not one on either
            // side's relation: Postgres still plans subqueries under it.
            finish_in(left, false)?;
            finish_in(right, false)?;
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
            finish_in(source, gated)?;
            fold_named(returning, &table.columns)
        }
        P::Update {
            table,
            assignments,
            source,
            returning,
        } => {
            finish_in(source, gated)?;
            let s = schema(source)?;
            assignments.iter_mut().try_for_each(|(_, e)| fold(e, &s))?;
            fold_named(returning, &table.columns)
        }
        other => Err(crate::error::SqlError::internal(&format!(
            "finishing an unknown plan node {other:?}"
        ))),
    }
}
