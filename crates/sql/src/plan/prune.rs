//! The columns a statement reads, so each scan produces only those (Postgres's
//! `use_physical_tlist` aside, a scan's target list is what the query uses).

use std::collections::BTreeSet;

use crate::bind::Statement;
use crate::ir::{ColId, Expr, Rel};

fn expr(e: &Expr, out: &mut BTreeSet<ColId>) {
    e.visit(&mut |x| match x {
        Expr::Col { id, .. } => {
            out.insert(*id);
        }
        Expr::Subquery { rel, .. } => subquery(rel, out),
        _ => {}
    });
}

/// The columns `r` reads other than as arguments of calls that give rows, those within
/// subqueries too: only these need go on beside such calls' rows.
pub(crate) fn beside_sets(r: &Rel, out: &mut BTreeSet<ColId>) {
    r.walk(&mut |n| match n {
        Rel::Expand { on, .. } => on.iter().for_each(|e| expr(e, out)),
        Rel::Append { inputs, .. } => by_place(inputs, out),
        n => n.each_expr(|e| expr(e, out)),
    });
}

/// Adds the columns read anywhere in `r`, its subqueries included, to `out`, which holds those that
/// are read of `r`. A filter directly over a scan does not count: the scan evaluates that over the
/// whole row and need not produce its columns. What a projection computes, a grouping aggregates or
/// the members of a union give for nobody to read goes (`remove_unused_subquery_outputs`).
pub(crate) fn rel(r: &mut Rel, out: &mut BTreeSet<ColId>) {
    let wanted = |id: &ColId, out: &BTreeSet<ColId>| out.contains(id);
    match r {
        Rel::Filter { input, pred } if matches!(input.as_ref(), Rel::Scan { .. }) => {
            // Only its subqueries' columns reach beyond the scan.
            pred.visit(&mut |x| {
                if let Expr::Subquery { rel: r, .. } = x {
                    subquery(r, out);
                }
            });
            return;
        }
        Rel::Project { exprs, .. } => {
            exprs.retain(|(id, e)| wanted(id, out) || e.is_volatile());
        }
        Rel::Aggregate { groups, aggs, .. } if !groups.is_empty() => {
            aggs.retain(|(id, a)| wanted(id, out) || a.is_volatile());
        }
        Rel::Append { inputs, cols, .. } => {
            let kept: Vec<bool> = cols.iter().map(|(id, _)| wanted(id, out)).collect();
            for i in inputs {
                let own = i.output();
                let ids = own.iter().zip(&kept).filter(|(_, k)| **k);
                let ids: Vec<ColId> = ids.map(|((id, _), _)| *id).collect();
                out.extend(&ids);
                if ids.len() < own.len() {
                    let whole = std::mem::replace(i, crate::bind::one_row());
                    *i = crate::bind::keep_only(whole, &ids);
                }
            }
            let mut kept = kept.into_iter();
            cols.retain(|_| kept.next().unwrap_or(true));
        }
        _ => {}
    }
    r.each_expr(|e| expr(e, out));
    r.inputs_mut().for_each(|i| rel(i, out));
}

/// The same for a subquery within an expression, which is left as it is.
fn subquery(r: &Rel, out: &mut BTreeSet<ColId>) {
    r.walk(&mut |n| {
        if let Rel::Append { inputs, .. } = n {
            by_place(inputs, out);
        }
        n.each_expr(|e| expr(e, out));
    });
}

/// Every column of `inputs`, which are read by their places.
fn by_place(inputs: &[Rel], out: &mut BTreeSet<ColId>) {
    let columns = inputs.iter().flat_map(Rel::output);
    out.extend(columns.map(|(id, _)| id));
}

/// Every column the statement reads or returns, its init subqueries included; what they compute
/// for nobody goes.
pub(crate) fn needed(stmt: &mut Statement, inits: &mut [Rel]) -> BTreeSet<ColId> {
    let mut out = BTreeSet::new();
    for r in inits {
        out.extend(r.output().first().map(|(id, _)| *id));
        rel(r, &mut out);
    }
    let source = match stmt {
        Statement::Select { rel, output } => {
            out.extend(output.iter().map(|c| c.id));
            rel
        }
        Statement::Insert {
            source, returning, ..
        } => {
            out.extend(source.output().into_iter().map(|(id, _)| id));
            returning.iter().for_each(|(_, e)| expr(e, &mut out));
            source
        }
        Statement::Update {
            source,
            cols,
            assignments,
            returning,
            ..
        } => {
            out.extend(cols.iter().copied());
            assignments.iter().for_each(|(_, e)| expr(e, &mut out));
            returning.iter().for_each(|(_, e)| expr(e, &mut out));
            source
        }
        Statement::Delete {
            source,
            cols,
            returning,
            ..
        } => {
            out.extend(cols.iter().copied());
            returning.iter().for_each(|(_, e)| expr(e, &mut out));
            source
        }
    };
    rel(source, &mut out);
    out
}
