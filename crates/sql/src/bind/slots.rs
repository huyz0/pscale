//! Literals whose value a plan must not leave open.

use crate::ir::Expr;

/// Drops the slot of every literal in `e` at a location in `pinned`.
pub(crate) fn unslot(e: &mut Expr, pinned: &[u32]) {
    if let Expr::Const { slot, .. } = e
        && slot.is_some_and(|l| pinned.contains(&l))
    {
        *slot = None;
    }
    for c in e.children_mut() {
        unslot(c, pinned);
    }
    if let Expr::Subquery { rel, .. } = e {
        crate::plan::generic::for_each_rel_expr(rel, &mut |x| unslot(x, pinned));
    }
}

pub(crate) fn strip_slots(e: &mut Expr) {
    if let Expr::Const { slot, .. } = e {
        *slot = None;
    }
    for c in e.children_mut() {
        strip_slots(c);
    }
}

/// [`strip_slots`], those in subqueries too.
pub(crate) fn strip_all_slots(e: &mut Expr) {
    if let Expr::Const { slot, .. } = e {
        *slot = None;
    }
    for c in e.children_mut() {
        strip_all_slots(c);
    }
    if let Expr::Subquery { rel, .. } = e {
        crate::plan::generic::for_each_rel_expr(rel, &mut strip_all_slots);
    }
}
