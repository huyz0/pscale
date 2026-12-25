//! What a plan node holds: its expressions and its inputs.

use super::super::{KeyPart, PhysicalPlan};
use crate::expr::Expr;

impl PhysicalPlan {
    /// The expressions the node itself holds, not its inputs'.
    pub fn exprs(&self) -> Vec<&Expr> {
        match self {
            PhysicalPlan::Values { rows, .. } => rows.iter().flatten().collect(),
            PhysicalPlan::SeqScan { filter, .. } => filter.iter().collect(),
            PhysicalPlan::IndexScan { lo, hi, filter, .. } => lo
                .iter()
                .chain(hi)
                .flat_map(|b| &b.values)
                .chain(filter)
                .collect(),
            PhysicalPlan::IndexProbe { key, filter, .. } => {
                key.iter().flat_map(KeyPart::exprs).chain(filter).collect()
            }
            PhysicalPlan::PkGet { key, filter, .. } => key.iter().chain(filter).collect(),
            PhysicalPlan::Keyed { .. }
            | PhysicalPlan::Append { .. }
            | PhysicalPlan::First { .. }
            | PhysicalPlan::Common { .. }
            | PhysicalPlan::LockRows { .. } => vec![],
            PhysicalPlan::Filter { predicate, .. } => vec![predicate],
            PhysicalPlan::Project { exprs, .. } => named_exprs(exprs),
            PhysicalPlan::Expand { sets, on, .. } => {
                sets.iter().flat_map(|s| &s.args).chain(on).collect()
            }
            PhysicalPlan::HashAggregate { group_by, aggs, .. } => {
                let mut v = named_exprs(group_by);
                for (a, _) in aggs {
                    v.extend(a.exprs().chain(&a.direct));
                }
                v
            }
            PhysicalPlan::Window {
                order,
                frame,
                calls,
                ..
            } => {
                let keys = order.iter().map(|k| &k.expr);
                let calls = calls.iter().flat_map(|(f, _)| f.exprs());
                keys.chain(frame.exprs()).chain(calls).collect()
            }
            PhysicalPlan::Sort { keys, .. } => keys.iter().map(|k| &k.expr).collect(),
            PhysicalPlan::Nearest {
                query,
                beside,
                below,
                ..
            } => {
                let beside = beside.iter().flat_map(|b| b.exprs());
                [query].into_iter().chain(beside).chain(below).collect()
            }
            PhysicalPlan::Ranking { query, .. } => vec![query],
            PhysicalPlan::Lateral { args, .. } => args.iter().map(|(e, _)| e).collect(),
            PhysicalPlan::Matching { any, .. } => any.iter().flat_map(|m| m.exprs()).collect(),
            PhysicalPlan::Limit { limit, offset, .. } => limit.iter().chain(offset).collect(),
            PhysicalPlan::HashJoin { keys, residual, .. } => keys
                .iter()
                .flat_map(|(l, r)| [l, r])
                .chain(residual)
                .collect(),
            PhysicalPlan::NestedLoopJoin { predicate, .. } => predicate.iter().collect(),
            PhysicalPlan::Delete { returning, .. } => named_exprs(returning),
            PhysicalPlan::Insert {
                returning, check, ..
            } => named_exprs(returning).into_iter().chain(check).collect(),
            PhysicalPlan::Update {
                assignments,
                returning,
                check,
                ..
            } => {
                let mut v: Vec<&Expr> = assignments.iter().map(|(_, e)| e).collect();
                v.extend(named_exprs(returning));
                v.extend(check);
                v
            }
        }
    }

    /// The node's inputs, left to right.
    pub fn children(&self) -> Vec<&PhysicalPlan> {
        match self {
            PhysicalPlan::Values { .. }
            | PhysicalPlan::Common { .. }
            | PhysicalPlan::SeqScan { .. }
            | PhysicalPlan::IndexScan { .. }
            | PhysicalPlan::IndexProbe { .. }
            | PhysicalPlan::PkGet { .. } => vec![],
            PhysicalPlan::Keyed { input, .. }
            | PhysicalPlan::Filter { input, .. }
            | PhysicalPlan::Project { input, .. }
            | PhysicalPlan::Expand { input, .. }
            | PhysicalPlan::HashAggregate { input, .. }
            | PhysicalPlan::Window { input, .. }
            | PhysicalPlan::Sort { input, .. }
            | PhysicalPlan::First { input, .. }
            | PhysicalPlan::Lateral { input, .. }
            | PhysicalPlan::Ranking { input, .. }
            | PhysicalPlan::Limit { input, .. } => vec![input],
            PhysicalPlan::Append { inputs, .. } => inputs.iter().collect(),
            PhysicalPlan::Nearest {
                input, path, rest, ..
            } => {
                let all = [input].into_iter().chain(path).chain(rest);
                all.map(|p| &**p).collect()
            }
            PhysicalPlan::Matching {
                input, path, exact, ..
            } => {
                let all = [input].into_iter().chain(path).chain(exact);
                all.map(|p| &**p).collect()
            }
            PhysicalPlan::LockRows { input, again, .. } => vec![input, &again.plan],
            PhysicalPlan::HashJoin { left, right, .. }
            | PhysicalPlan::NestedLoopJoin { left, right, .. } => vec![left, right],
            PhysicalPlan::Insert { source, .. }
            | PhysicalPlan::Update { source, .. }
            | PhysicalPlan::Delete { source, .. } => vec![source],
        }
    }
}

fn named_exprs(v: &[(Expr, String)]) -> Vec<&Expr> {
    v.iter().map(|(e, _)| e).collect()
}
