//! The plan of a statement whose relations are planned: a query's, or that of a write.

use std::collections::BTreeSet;

use pscale_exec::expr::Expr as X;
use pscale_exec::plan::{Merge, OnConflict, PhysicalPlan as P};

use super::joined::{self, Beside};
use super::{build, compose, lower, prune, reorder};
use crate::bind::{OutputColumn, Statement};
use crate::error::SqlResult;
use crate::ir::{ColId, Expr};

fn returning(r: &[(OutputColumn, Expr)], row: &[ColId]) -> SqlResult<Vec<(X, String)>> {
    let low = lower::Lowerer { layout: row };
    r.iter()
        .map(|(c, e)| Ok((low.expr(e)?, c.name.clone())))
        .collect()
}

/// `e` over a row whose columns are `row`.
fn over(e: Option<&Expr>, row: &[ColId]) -> SqlResult<Option<X>> {
    let low = lower::Lowerer { layout: row };
    e.map(|e| low.expr(e)).transpose()
}

/// Plans `update`, whose rows are joined to those of `beside`, if any.
fn plan_update(b: &mut build::Builder, update: Statement, beside: Option<&Beside>) -> SqlResult<P> {
    let Statement::Update {
        table,
        source,
        cols,
        assignments,
        returning: ret,
        row,
        check,
        options: _,
        merge,
    } = update
    else {
        unreachable!("an update");
    };
    let built = b.rel(&source)?;
    let all = joined::layout(&cols, beside);
    let low = lower::Lowerer { layout: &all };
    let assignments = (assignments.iter())
        .map(|(c, e)| Ok((*c, low.expr(e)?)))
        .collect::<SqlResult<_>>()?;
    Ok(P::Update {
        table: build::named_ref(&table, &cols, b.names)?,
        assignments,
        source: Box::new(match beside {
            Some(_) => joined::rows(built, &all)?,
            None => reorder(built, &all)?,
        }),
        returning: returning(&ret, &joined::layout(&row, beside))?,
        // That of a `MERGE` reads the number too.
        check: over(check.as_ref(), &joined::layout(&row, beside))?,
        joined: beside.map(|j| j.build(b, &cols)).transpose()?,
        merge: merge.map(|m| {
            let beside = beside.into_iter().flat_map(|j| &j.cols);
            Box::new(Merge {
                actions: m.actions,
                updates: m.updates,
                from: beside.map(|(id, _)| *id).position(|id| Some(id) == m.from),
            })
        }),
    })
}

/// Builds `stmt`, whose rows are joined to those of `beside`, if any.
pub(super) fn root(
    b: &mut build::Builder,
    stmt: Statement,
    beside: Option<&Beside>,
) -> SqlResult<P> {
    Ok(match stmt {
        Statement::Select { rel, output } => {
            let built = b.rel(&rel)?;
            let ids: Vec<ColId> = output.iter().map(|c| c.id).collect();
            let plan = reorder(built, &ids)?;
            // The client's column names, whatever the node above named them.
            match compose(plan) {
                P::Project { input, exprs } => P::Project {
                    input,
                    exprs: exprs
                        .into_iter()
                        .zip(output)
                        .map(|((e, _), c)| (e, c.name))
                        .collect(),
                },
                plan => P::Project {
                    input: Box::new(plan),
                    exprs: output
                        .into_iter()
                        .enumerate()
                        .map(|(i, c)| (X::Column(i), c.name))
                        .collect(),
                },
            }
        }
        Statement::Insert {
            table,
            source,
            returning: ret,
            row,
            check,
            conflict,
            options: _,
        } => {
            let conflict = conflict.map(|c| {
                let update = c.update.map(|u| {
                    let beside = Beside::met(&u);
                    plan_update(b, *u.update, Some(&beside))
                });
                let conflict = OnConflict {
                    arbiters: joined::arbiters(&table, &c.arbiters)?,
                    update: update.transpose()?,
                };
                SqlResult::Ok(Box::new(conflict))
            });
            let built = b.rel(&source)?;
            let ids: Vec<ColId> = source.output().iter().map(|(id, _)| *id).collect();
            P::Insert {
                table: build::named_ref(&table, &row, b.names)?,
                columns: (0..table.columns.len()).collect(),
                source: Box::new(reorder(built, &ids)?),
                returning: returning(&ret, &row)?,
                check: over(check.as_ref(), &row)?,
                conflict: conflict.transpose()?,
            }
        }
        update @ Statement::Update { .. } => plan_update(b, update, beside)?,
        Statement::Delete {
            table,
            source,
            cols,
            returning: ret,
        } => {
            let built = b.rel(&source)?;
            let all = joined::layout(&cols, beside);
            P::Delete {
                table: build::named_ref(&table, &cols, b.names)?,
                source: Box::new(match beside {
                    Some(_) => joined::rows(built, &all)?,
                    None => reorder(built, &all)?,
                }),
                returning: returning(&ret, &all)?,
                joined: beside.map(|j| j.build(b, &cols)).transpose()?,
            }
        }
    })
}

/// The columns read above calls that give rows, or in no such call, by `stmt` and what it is joined to.
pub(super) fn beside_sets(stmt: &Statement, beside: Option<&Beside>, out: &mut BTreeSet<ColId>) {
    out.extend(beside.into_iter().flat_map(|b| &b.cols).map(|(id, _)| *id));
    match stmt {
        Statement::Select { output, .. } => out.extend(output.iter().map(|c| c.id)),
        Statement::Update { cols, .. } | Statement::Delete { cols, .. } => out.extend(cols),
        Statement::Insert { .. } => {}
    }
    for source in stmt.sources().into_iter().flatten() {
        let mut all = source.output().into_iter().map(|(id, _)| id);
        match stmt {
            // Of an insert's rows, and of those in their way, all that its scan has is read.
            Statement::Insert { .. } => out.extend(all),
            _ => out.extend(all.next()),
        }
        prune::beside_sets(source, out);
    }
}
