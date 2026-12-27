//! Whether what a plan gives depends on nothing but its rows: neither on the session's settings, which are
//! not sent, nor on how often something is computed.

use crate::expr::Expr;
use crate::plan::PhysicalPlan;
use crate::types::Field;

/// False too for a plan whose expressions have no types.
pub(super) fn is_free(plan: &PhysicalPlan) -> bool {
    let kids = plan.children();
    kids.iter().all(|k| is_free(k)) && own(plan, &kids).unwrap_or(false)
}

/// The same of what the node itself computes over `kids`.
fn own(plan: &PhysicalPlan, kids: &[&PhysicalPlan]) -> Option<bool> {
    if plan.exprs().is_empty() {
        return Some(true);
    }
    let of = |e: &Expr, over: &[Field]| !e.is_volatile() && !e.reads_session(over);
    let mut over = match plan {
        PhysicalPlan::SeqScan { table, .. }
        | PhysicalPlan::IndexScan { table, .. }
        | PhysicalPlan::IndexProbe { table, .. }
        | PhysicalPlan::PkGet { table, .. } => table.columns.clone(),
        _ => vec![],
    };
    let mut right = 0;
    for kid in kids {
        right = over.len();
        over.extend(kid.schema().ok()?);
    }
    Some(match plan {
        PhysicalPlan::HashJoin { keys, residual, .. } => {
            keys.iter()
                .all(|(l, r)| of(l, &over[..right]) && of(r, &over[right..]))
                && residual.iter().all(|e| of(e, &over))
        }
        _ => plan.exprs().into_iter().all(|e| of(e, &over)),
    })
}
