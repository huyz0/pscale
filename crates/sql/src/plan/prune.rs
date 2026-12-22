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
        Expr::Subquery { rel: r, .. } => rel(r, out),
        _ => {}
    });
}

/// The columns `r` reads other than as arguments of calls that give rows, those within
/// subqueries too: only these need go on beside such calls' rows.
pub(crate) fn beside_sets(r: &Rel, out: &mut BTreeSet<ColId>) {
    r.walk(&mut |n| match n {
        Rel::Expand { on, .. } => on.iter().for_each(|e| expr(e, out)),
        n => n.each_expr(|e| expr(e, out)),
    });
}

/// Every column read anywhere in `r`, its subqueries included, except by a filter directly
/// over a scan: the scan evaluates that over the whole row and need not produce its columns.
pub(crate) fn rel(r: &Rel, out: &mut BTreeSet<ColId>) {
    r.walk(&mut |n| {
        if let Rel::Filter { input, pred } = n
            && matches!(input.as_ref(), Rel::Scan { .. })
        {
            // Only its subqueries' columns reach beyond the scan.
            pred.visit(&mut |x| {
                if let Expr::Subquery { rel: r, .. } = x {
                    rel(r, out);
                }
            });
            return;
        }
        n.each_expr(|e| expr(e, out));
    });
}

/// Every column the statement reads or returns, its init subqueries included.
pub(crate) fn needed(stmt: &Statement, inits: &[Rel]) -> BTreeSet<ColId> {
    let mut out = BTreeSet::new();
    for r in inits {
        rel(r, &mut out);
        out.extend(r.output().first().map(|(id, _)| *id));
    }
    let returning = match stmt {
        Statement::Select { rel: r, output } => {
            rel(r, &mut out);
            out.extend(output.iter().map(|c| c.id));
            &[][..]
        }
        Statement::Insert {
            source, returning, ..
        } => {
            rel(source, &mut out);
            out.extend(source.output().into_iter().map(|(id, _)| id));
            returning
        }
        Statement::Update {
            source,
            cols,
            assignments,
            returning,
            ..
        } => {
            rel(source, &mut out);
            out.extend(cols.iter().copied());
            assignments.iter().for_each(|(_, e)| expr(e, &mut out));
            returning
        }
        Statement::Delete {
            source,
            cols,
            returning,
            ..
        } => {
            rel(source, &mut out);
            out.extend(cols.iter().copied());
            returning
        }
    };
    returning.iter().for_each(|(_, e)| expr(e, &mut out));
    out
}
