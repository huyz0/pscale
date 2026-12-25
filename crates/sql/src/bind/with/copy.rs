//! A query of a `WITH` put in the place of what refers to it.

use std::collections::BTreeMap;

use crate::bind::Binder;
use crate::ir::{ColId, Common, Expr, Rel};
use crate::types::SqlType;

type Put<'p> = &'p mut dyn FnMut(&[(ColId, SqlType)]) -> Rel;

/// Replaces each reference to the query `id` in `rel` by what `put` gives for its columns.
pub(super) fn place(rel: &mut Rel, id: u32, put: Put<'_>) {
    if let Rel::Common(c) = rel {
        if c.id == id {
            *rel = put(&c.cols);
        }
        return;
    }
    rel.each_expr_mut(|e| place_in(e, id, put));
    for i in rel.inputs_mut() {
        place(i, id, put);
    }
}

/// The same in the subqueries of `e`.
pub(super) fn place_in(e: &mut Expr, id: u32, put: Put<'_>) {
    if let Expr::Subquery { rel, .. } = e {
        place(rel, id, put);
    }
    for c in e.children_mut() {
        place_in(c, id, put);
    }
}

/// Which number of a statement one is.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Of {
    Column,
    Query,
}

/// Calls `made` on every column and query that `rel` makes, and `read` on each it reads.
fn numbers(rel: &mut Rel, made: &mut dyn FnMut(Of, &mut u32), read: &mut dyn FnMut(Of, &mut u32)) {
    let mut col = |id: &mut ColId| made(Of::Column, id);
    match rel {
        Rel::Scan { cols, .. } => cols.iter_mut().for_each(col),
        Rel::Values { cols, .. } | Rel::Append { cols, .. } => {
            cols.iter_mut().for_each(|(id, _)| col(id));
        }
        Rel::Project { exprs, .. } => exprs.iter_mut().for_each(|(id, _)| col(id)),
        // Made once the statement is bound.
        Rel::Ranking { .. } => {}
        Rel::Expand {
            sets, ordinality, ..
        } => {
            let each = sets.iter_mut().flat_map(|s| &mut s.cols);
            each.map(|(id, _)| id).chain(ordinality).for_each(col);
        }
        Rel::Aggregate { groups, aggs, .. } => {
            groups.iter_mut().for_each(|(id, _)| col(id));
            aggs.iter_mut().for_each(|(id, _)| col(id));
        }
        Rel::Window { calls, .. } => calls.iter_mut().for_each(|(id, _)| col(id)),
        Rel::Common(Common { id, cols, from, .. }) => {
            cols.iter_mut().for_each(|(id, _)| col(id));
            from.iter_mut().for_each(|id| read(Of::Column, id));
            read(Of::Query, id);
        }
        Rel::Lateral { cols, .. } => cols.iter_mut().for_each(|(id, _)| col(id)),
        Rel::With { queries, .. } => {
            for (id, work) in queries {
                made(Of::Query, id);
                work.iter_mut().for_each(|(id, _)| made(Of::Query, id));
            }
        }
        Rel::LockRows { marks, .. } => {
            let cols = marks.iter_mut().flat_map(|m| &mut m.cols);
            cols.for_each(|id| read(Of::Column, id));
        }
        // It runs once, so there is no other copy.
        Rel::Write(..) => {}
        Rel::Filter { .. }
        | Rel::Join { .. }
        | Rel::Sort { .. }
        | Rel::First { .. }
        | Rel::Limit { .. } => {}
    }
    rel.each_expr_mut(|e| numbers_in(e, made, read));
    for i in rel.inputs_mut() {
        numbers(i, made, read);
    }
}

fn numbers_in(
    e: &mut Expr,
    made: &mut dyn FnMut(Of, &mut u32),
    read: &mut dyn FnMut(Of, &mut u32),
) {
    match e {
        Expr::Col { id, .. } => read(Of::Column, id),
        Expr::Subquery { rel, .. } => numbers(rel, made, read),
        _ => {}
    }
    for c in e.children_mut() {
        numbers_in(c, made, read);
    }
}

/// Gives all that `def` makes new numbers, and `from`, columns of it, theirs.
pub(super) fn renew(def: &mut Rel, from: &mut [ColId], b: &mut Binder<'_>) {
    let mut new: BTreeMap<(Of, u32), u32> = BTreeMap::new();
    let made = &mut |of: Of, id: &mut u32| {
        let next = match of {
            Of::Column => {
                b.names.repeat(*id);
                b.next_col += 1;
                b.next_col - 1
            }
            Of::Query => b.new_with(),
        };
        new.insert((of, *id), next);
        *id = next;
    };
    numbers(def, made, &mut |_, _| {});
    // The new numbers are none of the old ones.
    let read = &mut |of: Of, id: &mut u32| {
        if let Some(n) = new.get(&(of, *id)) {
            *id = *n;
        }
    };
    numbers(def, &mut |_, _| {}, read);
    from.iter_mut().for_each(|id| read(Of::Column, id));
}
