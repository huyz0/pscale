//! The columns a statement reads, so each scan produces only those (Postgres's
//! `use_physical_tlist` aside, a scan's target list is what the query uses).

use std::collections::BTreeSet;

use pscale_exec::plan::Gives;

use super::inits::Init;
use super::joined::Beside;
use crate::bind::{DoUpdate, Statement};
use crate::ir::{ColId, Common, Expr, Leaf, Mark, Rel, SortKey};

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
        Rel::Common(c) => out.extend(&c.from),
        Rel::Lateral { from, args, .. } => {
            out.extend(from.iter());
            args.iter().for_each(|e| expr(e, out));
        }
        Rel::LockRows { marks, leaves, .. } => locks(marks, leaves, out),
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
        Rel::LockRows { marks, leaves, .. } => locks(marks, leaves, out),
        Rel::Common(Common { cols, from, .. }) | Rel::Lateral { cols, from, .. } => {
            let read = cols.iter().zip(from);
            let read: Vec<ColId> = read
                .filter(|((id, _), _)| wanted(id, out))
                .map(|(_, from)| *from)
                .collect();
            out.extend(read);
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
        Rel::Ranking { column, .. } => {
            out.insert(*column);
        }
        _ => {}
    }
    if let Rel::Window { calls, .. } = r {
        calls.retain(|(id, c)| wanted(id, out) || c.is_volatile());
        if calls.is_empty() {
            unsorted(r);
            return rel(r, out);
        }
    }
    r.each_expr(|e| expr(e, out));
    let sorted = shared_sort(r);
    r.inputs_mut().for_each(|i| rel(i, out));
    if let (Rel::Window { input, .. }, Some(keys)) = (r, sorted)
        && !sort_below(input).is_some_and(|below| below.starts_with(&keys))
    {
        // What sorted for both windows went with the one below.
        let rows = std::mem::replace(input.as_mut(), crate::bind::one_row());
        **input = match rows {
            Rel::Sort { input, .. } => Rel::Sort { input, keys },
            rows => Rel::Sort {
                input: Box::new(rows),
                keys,
            },
        };
    }
}

/// What locks read of their input.
fn locks(marks: &[Mark], leaves: &[Leaf], out: &mut BTreeSet<ColId>) {
    out.extend(marks.iter().flat_map(Mark::key));
    out.extend(leaves.iter().flat_map(|l| &l.cols));
}

/// The keys of the sort that `r` is, or that is under it with nothing but windows between.
fn sort_below(r: &Rel) -> Option<&[SortKey]> {
    match r {
        Rel::Window { input, .. } => sort_below(input),
        Rel::Sort { keys, .. } => Some(keys),
        _ => None,
    }
}

/// What `r` needs its input sorted by, if it is a window over another one, whose sort it shares.
fn shared_sort(r: &Rel) -> Option<Vec<SortKey>> {
    let Rel::Window {
        input,
        partition,
        order,
        ..
    } = r
    else {
        return None;
    };
    if !matches!(input.as_ref(), Rel::Window { .. }) {
        return None;
    }
    let keys = sort_below(input)?;
    let needs = |k: &SortKey| partition.contains(&k.expr) || order.iter().any(|o| o.expr == k.expr);
    let count = keys.iter().rposition(needs).map_or(0, |at| at + 1);
    (count > 0).then(|| keys[..count].to_vec())
}

/// `r`, a window that computes nothing, as its input without the sort for it.
fn unsorted(r: &mut Rel) {
    let Rel::Window {
        input,
        partition,
        order,
        ..
    } = std::mem::replace(r, crate::bind::one_row())
    else {
        return;
    };
    let of_window =
        |k: &SortKey| partition.contains(&k.expr) || order.iter().any(|o| o.expr == k.expr);
    *r = match *input {
        Rel::Sort { input, keys } if keys.iter().all(of_window) => *input,
        other => other,
    };
}

/// The same for a subquery within an expression, which is left as it is.
pub(super) fn subquery(r: &Rel, out: &mut BTreeSet<ColId>) {
    r.walk(&mut |n| {
        match n {
            Rel::Append { inputs, .. } => by_place(inputs, out),
            Rel::Common(c) => out.extend(&c.from),
            _ => {}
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
pub(super) fn needed(
    stmt: &mut Statement,
    inits: &mut [Init],
    beside: &mut Option<Beside>,
) -> BTreeSet<ColId> {
    let mut out = BTreeSet::new();
    read_by(stmt, beside, &mut out);
    // What reads an init comes after it.
    for i in inits.iter_mut().rev() {
        match i {
            Init::Rows(r)
            | Init::Subplan {
                rel: r,
                gives: Gives::Rows,
                ..
            } => rows(r, &mut out),
            Init::Write(w) => {
                // Each value that it returns is computed, whoever reads it.
                out.extend(w.stmt.returned().iter().map(|(id, _)| *id));
                read_by(&mut w.stmt, &mut w.beside, &mut out);
                continue;
            }
            _ => out.extend(i.output()),
        }
        i.rels_mut().for_each(|r| rel(r, &mut out));
    }
    out
}

/// Adds what `stmt` alone reads or returns.
fn read_by(stmt: &mut Statement, beside: &mut Option<Beside>, out: &mut BTreeSet<ColId>) {
    if let Some(b) = beside {
        if let Statement::Update { cols, .. } | Statement::Delete { cols, .. } = stmt {
            out.extend(cols.iter().copied());
        }
        out.extend(b.cols.iter().map(|(id, _)| *id));
        b.recheck.iter_mut().for_each(|r| rel(r, out));
    }
    if let Some(DoUpdate { update, place, .. }) = met(stmt) {
        out.insert(*place);
        read_by(update, &mut None, out);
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
            returning.iter().for_each(|(_, e)| expr(e, out));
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
            assignments.iter().for_each(|(_, e)| expr(e, out));
            returning.iter().for_each(|(_, e)| expr(e, out));
            source
        }
        Statement::Delete {
            source,
            cols,
            returning,
            ..
        } => {
            out.extend(cols.iter().copied());
            returning.iter().for_each(|(_, e)| expr(e, out));
            source
        }
    };
    rel(source, out);
}

fn met(stmt: &mut Statement) -> Option<&mut DoUpdate> {
    match stmt {
        Statement::Insert { conflict, .. } => conflict.as_mut()?.update.as_mut(),
        _ => None,
    }
}

/// Leaves `r`, the rows of a query of a `WITH`, the columns that something reads, or one: the rows
/// may still be counted.
fn rows(r: &mut Rel, out: &mut BTreeSet<ColId>) {
    let all: Vec<ColId> = r.output().iter().map(|(id, _)| *id).collect();
    if !all.iter().any(|id| out.contains(id)) {
        out.extend(all.first());
    }
    let read: Vec<ColId> = all.iter().filter(|id| out.contains(id)).copied().collect();
    if read.len() < all.len() {
        let whole = std::mem::replace(r, crate::bind::one_row());
        *r = crate::bind::keep_only(whole, &read);
    }
}
