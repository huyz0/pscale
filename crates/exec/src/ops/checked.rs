//! What is known of a plan before it runs, so that a plan that runs many times is checked once.

use std::sync::Arc;

use super::append;
use super::project::List;
use crate::error::{ExecError, Result};
use crate::plan::{PhysicalPlan, TableRef};
use crate::types::Schema;

/// What building a plan's node needs that only its checked plan knows, kept so
/// that a plan run many times is checked once.
#[derive(Debug)]
pub(crate) struct Node {
    pub(super) schema: Arc<Schema>,
    /// The table it reads.
    pub(super) table: Option<Arc<TableRef>>,
    /// The select list of a projection.
    pub(super) list: Option<Arc<List>>,
    pub(super) children: Vec<Node>,
    /// Inputs that are built anew each time they run, in place of those in `children`.
    pub(super) again: Vec<Arc<Again>>,
}

/// A plan with what is known of it, kept to be built several times.
#[derive(Debug)]
pub(crate) struct Again {
    pub(super) plan: PhysicalPlan,
    pub(super) node: Node,
}

/// Every node is one the executor runs.
pub(crate) fn check(plan: &PhysicalPlan) -> Result<Node> {
    let schema = plan.schema()?;
    match plan {
        PhysicalPlan::Values { .. }
        | PhysicalPlan::SeqScan { .. }
        | PhysicalPlan::IndexScan { .. }
        | PhysicalPlan::IndexProbe { .. }
        | PhysicalPlan::PkGet { .. }
        | PhysicalPlan::Keyed { .. }
        | PhysicalPlan::Filter { .. }
        | PhysicalPlan::Project { .. }
        | PhysicalPlan::Expand { .. }
        | PhysicalPlan::Append { .. }
        | PhysicalPlan::Common { .. }
        | PhysicalPlan::Lateral { .. }
        | PhysicalPlan::Sort { .. }
        | PhysicalPlan::Nearest { .. }
        | PhysicalPlan::Ranking { .. }
        | PhysicalPlan::Matching { .. }
        | PhysicalPlan::HashAggregate { .. }
        | PhysicalPlan::Window { .. }
        | PhysicalPlan::First { .. }
        | PhysicalPlan::Gather { .. }
        | PhysicalPlan::Limit { .. }
        | PhysicalPlan::LockRows { .. }
        | PhysicalPlan::HashJoin { .. }
        | PhysicalPlan::NestedLoopJoin { .. } => {}
        other => {
            return Err(ExecError::unsupported(format!(
                "plan node {}",
                node_name(other)
            )));
        }
    }
    let table = match plan {
        PhysicalPlan::SeqScan { table, .. }
        | PhysicalPlan::IndexScan { table, .. }
        | PhysicalPlan::IndexProbe { table, .. }
        | PhysicalPlan::PkGet { table, .. } => Some(table),
        _ => None,
    };
    let (children, again) = match plan {
        PhysicalPlan::Nearest { .. }
        | PhysicalPlan::Matching { .. }
        | PhysicalPlan::Gather { .. } => {
            let again = |p: &PhysicalPlan| {
                let (plan, node) = (p.clone(), check(p)?);
                Ok(Arc::new(Again { plan, node }))
            };
            let inputs = plan.children().into_iter().map(again);
            (Vec::new(), inputs.collect::<Result<_>>()?)
        }
        // The other plan is seldom run.
        PhysicalPlan::LockRows { input, again, .. } => {
            let (plan, node) = (again.plan.clone(), check(&again.plan)?);
            (vec![check(input)?], vec![Arc::new(Again { plan, node })])
        }
        _ => {
            let children = plan.children().into_iter().map(check);
            let children: Vec<Node> = children.collect::<Result<_>>()?;
            if matches!(plan, PhysicalPlan::Append { .. }) {
                append::fits(children.iter().map(|c| &c.schema[..]), &schema)?;
            }
            (children, Vec::new())
        }
    };
    let list = match plan {
        PhysicalPlan::Project { exprs, .. } => {
            let exprs = exprs.iter().map(|(e, _)| e.clone()).collect();
            Some(Arc::new(List::new(exprs)))
        }
        _ => None,
    };
    Ok(Node {
        schema: Arc::new(schema),
        list,
        table: table.cloned().map(Arc::new),
        children,
        again,
    })
}

fn node_name(p: &PhysicalPlan) -> &'static str {
    match p {
        PhysicalPlan::Insert { .. } => "Insert",
        PhysicalPlan::Update { .. } => "Update",
        PhysicalPlan::Delete { .. } => "Delete",
        _ => "node",
    }
}
