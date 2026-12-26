//! The last planning pass: every expression of the plan gets its `IN` lists lowered as
//! Postgres's parser lowers them, then is constant-folded as `eval_const_expressions` folds
//! it, over the schema it is evaluated against. A fold that fails (`1 / 0`) fails planning,
//! as it does in Postgres, even when no row would reach it.

use pscale_exec::expr::{Expr as X, Folding};
use pscale_exec::plan::{JoinKind, Joined, PhysicalPlan as P, TableRef};
use pscale_exec::types::{Datum, Field, SqlType};

use super::full;
use super::lower::from_exec;
use crate::error::SqlResult;

fn fold(e: &mut X, input: &[Field], f: &Folding<'_>) -> SqlResult<()> {
    *e = e.lower_in_lists().fold_in(input, f).map_err(from_exec)?;
    Ok(())
}

fn fold_opt(e: &mut Option<X>, input: &[Field], f: &Folding<'_>) -> SqlResult<()> {
    e.as_mut().map_or(Ok(()), |e| fold(e, input, f))
}

/// A write's `check`: a constant part that fails to compute stays, to fail at the first row, as
/// `ExecRelCheck` prepares the conditions only once it has one.
fn fold_check(check: &mut Option<X>, input: &[Field], f: &Folding<'_>) {
    if let Some(e) = check {
        *e = e.lower_in_lists();
        if let Ok(folded) = e.clone().fold_in(input, f) {
            *e = folded;
        }
    }
}

fn fold_named(es: &mut [(X, String)], input: &[Field], f: &Folding<'_>) -> SqlResult<()> {
    es.iter_mut().try_for_each(|(e, _)| fold(e, input, f))
}

/// Finishes the plan in `joined`; returns the columns that a write to `table` has at hand.
fn finish_joined(
    joined: &mut Option<Box<Joined>>,
    table: &TableRef,
    f: &Folding<'_>,
) -> SqlResult<Vec<Field>> {
    let mut columns = table.columns.clone();
    if let Some(j) = joined {
        if let Some(p) = &mut j.recheck {
            finish_in(p, false, f)?;
        }
        columns.extend_from_slice(&j.columns);
    }
    Ok(columns)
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
/// folds to `false` or null becomes an empty `VALUES`, which reads nothing. The statement's
/// plans share `folding`.
pub(crate) fn finish(p: &mut P, folding: &Folding<'_>) -> SqlResult<()> {
    finish_in(p, false, folding)
}

/// `finish` under a restriction folded to `false` or null when `gated`: a LIMIT or DISTINCT ON
/// below a filter is a subquery Postgres plans separately, and it plans none under a
/// constant-false restriction (`relation_excluded_by_constraints`), so nothing in it is folded;
/// everything of this query level still is.
fn finish_in(p: &mut P, gated: bool, folding: &Folding<'_>) -> SqlResult<()> {
    if gated && matches!(p, P::Limit { .. } | P::First { .. }) {
        *p = P::Values {
            schema: schema(p)?,
            rows: Vec::new(),
        };
        return Ok(());
    }
    fold_node(p, gated, folding)?;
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

fn fold_node(p: &mut P, gated: bool, folding: &Folding<'_>) -> SqlResult<()> {
    match p {
        P::Common { .. } => Ok(()),
        P::Values { rows, .. } => rows
            .iter_mut()
            .flatten()
            .try_for_each(|e| fold(e, &[], folding)),
        P::SeqScan { table, filter, .. } => fold_opt(filter, &table.columns, folding),
        // The predicate first: one that folds to `false` or null gates the subqueries below.
        P::Filter { input, predicate } => {
            fold(predicate, &schema(input)?, folding)?;
            let gated = gated || never(predicate);
            finish_in(input, gated, folding)
        }
        P::Project { input, exprs } => {
            finish_in(input, gated, folding)?;
            fold_named(exprs, &schema(input)?, folding)
        }
        P::Expand {
            input,
            carry,
            sets,
            on,
            ..
        } => {
            finish_in(input, gated, folding)?;
            let s = schema(input)?;
            let args = sets.iter_mut().flat_map(|s| &mut s.args);
            args.into_iter().try_for_each(|e| fold(e, &s, folding))?;
            let kept = carry.iter().map(|&i| s[i].clone());
            let given = sets.iter().flat_map(|s| s.cols.iter().cloned());
            let number = Field::new("", SqlType::INT8, true);
            let all: Vec<Field> = kept.chain(given).chain([number]).collect();
            fold_opt(on, &all, folding)
        }
        P::Lateral { input, args, .. } => {
            finish_in(input, gated, folding)?;
            let s = schema(input)?;
            args.iter_mut().try_for_each(|(e, _)| fold(e, &s, folding))
        }
        P::HashAggregate {
            input,
            group_by,
            aggs,
        } => {
            finish_in(input, gated, folding)?;
            let s = schema(input)?;
            fold_named(group_by, &s, folding)?;
            let keys = group_by.iter().map(|(e, name)| {
                let ty = e.ty(&s).map_err(from_exec)?;
                Ok(Field::new(name.clone(), ty, true))
            });
            let keys = keys.collect::<SqlResult<Vec<Field>>>()?;
            for (a, _) in aggs {
                a.direct
                    .iter_mut()
                    .try_for_each(|e| fold(e, &keys, folding))?;
                a.exprs_mut().try_for_each(|e| fold(e, &s, folding))?;
            }
            Ok(())
        }
        P::Window {
            input,
            frame,
            calls,
            ..
        } => {
            finish_in(input, gated, folding)?;
            let s = schema(input)?;
            let mut offsets = frame.exprs_mut();
            offsets.try_for_each(|e| fold(e, &[], folding))?;
            let mut calls = calls.iter_mut().flat_map(|(c, _)| c.exprs_mut());
            calls.try_for_each(|e| fold(e, &s, folding))
        }
        P::Sort { input, keys } => {
            finish_in(input, gated, folding)?;
            let s = schema(input)?;
            keys.iter_mut()
                .try_for_each(|k| fold(&mut k.expr, &s, folding))
        }
        P::First { input, .. } => finish_in(input, gated, folding),
        P::LockRows { input, again, .. } => {
            finish_in(input, gated, folding)?;
            finish_in(&mut again.plan, gated, folding)
        }
        P::Limit {
            input,
            limit,
            offset,
        } => {
            finish_in(input, gated, folding)?;
            fold_opt(limit, &[], folding)?;
            fold_opt(offset, &[], folding)
        }
        P::Append { inputs, .. } => {
            let mut each = inputs.iter_mut();
            each.try_for_each(|i| finish_in(i, gated, folding))
        }
        P::NestedLoopJoin {
            left,
            right,
            predicate,
            kind,
        } => {
            // A constant-false restriction above a join is a gating qual, not one on either
            // side's relation: Postgres still plans subqueries under it.
            finish_in(left, false, folding)?;
            finish_in(right, false, folding)?;
            let (left, right) = (&**left, &**right);
            let mut both = schema(left)?;
            let width = both.len();
            both.extend(schema(right)?);
            fold_opt(predicate, &both, folding)?;
            // One that gives no row is not planned at all.
            let nothing = gated || full::is_empty(left) && full::is_empty(right);
            match *kind == JoinKind::Full && !nothing {
                true => full::condition(predicate, &both, width),
                false => Ok(()),
            }
        }
        P::Insert {
            table,
            source,
            returning,
            check,
            conflict,
            ..
        } => {
            finish_in(source, gated, folding)?;
            if let Some(p) = super::joined::do_update(conflict) {
                finish_in(p, false, folding)?;
            }
            fold_named(returning, &table.columns, folding)?;
            fold_check(check, &table.columns, folding);
            Ok(())
        }
        P::Delete {
            table,
            source,
            returning,
            joined,
        } => {
            finish_in(source, gated, folding)?;
            let columns = finish_joined(joined, table, folding)?;
            fold_named(returning, &columns, folding)
        }
        P::Update {
            table,
            assignments,
            source,
            returning,
            check,
            joined,
            merge: _,
        } => {
            finish_in(source, gated, folding)?;
            let columns = finish_joined(joined, table, folding)?;
            let s = schema(source)?;
            assignments
                .iter_mut()
                .try_for_each(|(_, e)| fold(e, &s, folding))?;
            fold_named(returning, &columns, folding)?;
            fold_check(check, &columns, folding);
            Ok(())
        }
        P::Ranking { input, query, .. } => {
            finish_in(input, gated, folding)?;
            fold(query, &[], folding)
        }
        other => Err(crate::error::SqlError::internal(&format!(
            "finishing an unknown plan node {other:?}"
        ))),
    }
}
