//! Operators: a physical plan built into a tree of pull-based operators,
//! each handing out batches of up to [`BATCH_ROWS`] rows (OQ-53).
//!
//! [`build`] checks the whole plan first: a node, expression or type the
//! executor does not run yet fails with `0A000` before any row is read
//! (AC-76). Rows come from a [`TableSource`], which hands out row values
//! (see [`crate::row`]) for a table as of the query's snapshot.

mod agg;
mod basic;
mod gate;
mod hash;
mod join;
mod limit;
mod order;
mod prefix;
mod query;
mod sort;

use crate::batch::{BATCH_ROWS, Batch};
use crate::error::{ExecError, Result};
use crate::expr::Expr;
use crate::memory::MemoryBudget;
use crate::plan::{JoinKind, PhysicalPlan, TableRef};
use crate::scalar::eval::Env;
use crate::types::{Datum, Field};

pub use agg::HashAggregate;
pub use basic::{Filter, Project, SeqScan, ValuesOp};
pub use join::Join;
pub use limit::Limit;
pub use query::run_query;
pub use sort::Sort;

/// A cursor over a table's row values, in key order.
pub trait RowCursor {
    /// The next row value, or `None` at the end.
    fn next_row(&mut self) -> Result<Option<&[u8]>>;
}

/// Where scans read rows: the storage layer's view of each table at the
/// query's snapshot.
pub trait TableSource {
    /// A cursor over every row of `table`.
    fn scan<'s>(&'s self, table: &TableRef) -> Result<Box<dyn RowCursor + 's>>;
}

/// What every operator reads while running: parameters, init values and
/// the table source.
pub struct Context<'a> {
    /// Parameters and init values for expressions.
    pub env: Env<'a>,
    /// Table rows.
    pub source: &'a dyn TableSource,
}

/// A running operator over a context that lives for `'q`.
pub trait Operator<'q> {
    /// The output columns.
    fn schema(&self) -> &[Field];
    /// Fills `out` with the next batch and returns true, or returns false
    /// when done. `out` is the caller's: an operator overwrites all of it
    /// and reuses its buffers, so a pipeline allocates nothing per batch
    /// once warm. A batch may have no live rows.
    fn next(&mut self, cx: &Context<'q>, out: &mut Batch) -> Result<bool>;
}

/// An operator tree ready to run.
pub type BoxedOp<'q> = Box<dyn Operator<'q> + 'q>;

/// Builds `plan` into operators that keep rows against `budget`.
pub fn build<'q>(plan: &PhysicalPlan, budget: &MemoryBudget) -> Result<BoxedOp<'q>> {
    check(plan)?;
    build_node(plan, budget)
}

/// Every node, expression and type is one the executor runs.
fn check(plan: &PhysicalPlan) -> Result<()> {
    let schema = plan.schema()?;
    if let Some(f) = schema.iter().find(|f| !f.ty.kind.is_executed()) {
        return Err(ExecError::unsupported(format!(
            "type {} (column {})",
            f.ty, f.name
        )));
    }
    match plan {
        PhysicalPlan::Values { .. }
        | PhysicalPlan::SeqScan { .. }
        | PhysicalPlan::Filter { .. }
        | PhysicalPlan::Project { .. }
        | PhysicalPlan::Sort { .. }
        | PhysicalPlan::HashAggregate { .. }
        | PhysicalPlan::Limit { .. }
        | PhysicalPlan::HashJoin { .. }
        | PhysicalPlan::NestedLoopJoin { .. } => {}
        other => {
            return Err(ExecError::unsupported(format!(
                "plan node {}",
                node_name(other)
            )));
        }
    }
    for e in plan.exprs() {
        check_expr(e)?;
    }
    if let PhysicalPlan::SeqScan { table, .. } = plan
        && let Some(f) = table.columns.iter().find(|f| !f.ty.kind.is_executed())
    {
        return Err(ExecError::unsupported(format!(
            "type {} (column {})",
            f.ty, f.name
        )));
    }
    plan.children().into_iter().try_for_each(check)
}

fn check_expr(e: &Expr) -> Result<()> {
    let mut bad = None;
    e.visit(&mut |x| {
        if let Expr::Literal { ty, .. }
        | Expr::Param { ty, .. }
        | Expr::InitRef { ty, .. }
        | Expr::Cast { to: ty, .. }
        | Expr::AssignCast { to: ty, .. } = x
            && !ty.kind.is_executed()
            && bad.is_none()
        {
            bad = Some(*ty);
        }
    });
    match bad {
        Some(ty) => Err(ExecError::unsupported(format!("type {ty}"))),
        None => Ok(()),
    }
}

fn node_name(p: &PhysicalPlan) -> &'static str {
    match p {
        PhysicalPlan::IndexScan { .. } => "IndexScan",
        PhysicalPlan::PkGet { .. } => "PkGet",
        PhysicalPlan::HashAggregate { .. } => "HashAggregate",
        PhysicalPlan::HashJoin { .. } => "HashJoin",
        PhysicalPlan::NestedLoopJoin { .. } => "NestedLoopJoin",
        PhysicalPlan::Insert { .. } => "Insert",
        PhysicalPlan::Update { .. } => "Update",
        PhysicalPlan::Delete { .. } => "Delete",
        _ => "node",
    }
}

/// A join. Of an inner or semi join's condition, the conjuncts over no
/// column gate the join, tested once before either side is read, as
/// Postgres's planner makes them a gating `Result` (`create_gating_plan`);
/// an outer or anti join keeps them, as every left row is still emitted.
fn join<'q>(
    left: &PhysicalPlan,
    right: &PhysicalPlan,
    kind: JoinKind,
    keys: Vec<(Expr, Expr)>,
    cond: &Option<Expr>,
    schema: Vec<Field>,
    budget: &MemoryBudget,
) -> Result<BoxedOp<'q>> {
    let (gate, cond) = match cond.clone() {
        Some(c) if matches!(kind, JoinKind::Inner | JoinKind::Semi) => gate::split(c),
        c => (Vec::new(), c),
    };
    let j: BoxedOp<'q> = Box::new(Join::new(
        build_node(left, budget)?,
        build_node(right, budget)?,
        kind,
        keys,
        cond,
        schema,
        budget,
    ));
    Ok(if gate.is_empty() {
        j
    } else {
        Box::new(Filter::new(j, Expr::And(gate)))
    })
}

fn build_node<'q>(plan: &PhysicalPlan, budget: &MemoryBudget) -> Result<BoxedOp<'q>> {
    let schema = plan.schema()?;
    Ok(match plan {
        PhysicalPlan::Values { rows, .. } => Box::new(ValuesOp::new(schema, rows.clone())),
        PhysicalPlan::SeqScan {
            table,
            projection,
            filter,
        } => {
            // A pushed-down qual over no column gates the scan, as above.
            let (gate, filter) = match filter.clone().map(gate::split) {
                Some((gate, rows)) => (gate, rows),
                None => (Vec::new(), None),
            };
            let scan = Box::new(SeqScan::new(
                table.clone(),
                projection.clone(),
                filter,
                schema,
            ));
            if gate.is_empty() {
                scan
            } else {
                Box::new(Filter::new(scan, Expr::And(gate)))
            }
        }
        PhysicalPlan::HashJoin {
            left,
            right,
            kind,
            keys,
            residual,
        } => join(left, right, *kind, keys.clone(), residual, schema, budget)?,
        PhysicalPlan::NestedLoopJoin {
            left,
            right,
            kind,
            predicate,
        } => join(left, right, *kind, Vec::new(), predicate, schema, budget)?,
        PhysicalPlan::Filter { input, predicate } => {
            Box::new(Filter::new(build_node(input, budget)?, predicate.clone()))
        }
        PhysicalPlan::Project { input, exprs } => Box::new(Project::new(
            build_node(input, budget)?,
            exprs.iter().map(|(e, _)| e.clone()).collect(),
            schema,
        )),
        PhysicalPlan::HashAggregate {
            input,
            group_by,
            aggs,
        } => Box::new(HashAggregate::new(
            build_node(input, budget)?,
            group_by.iter().map(|(e, _)| e.clone()).collect(),
            aggs.iter().map(|(a, _)| a.clone()).collect(),
            schema,
            budget,
        )?),
        PhysicalPlan::Sort { input, keys } => Box::new(Sort::new(
            build_node(input, budget)?,
            keys.clone(),
            None,
            budget,
        )),
        PhysicalPlan::Limit {
            input,
            limit,
            offset,
        } => {
            // LIMIT over ORDER BY keeps only the first rows while sorting
            // (Postgres's bounded sort) when the counts are constants.
            if let PhysicalPlan::Sort {
                input: sorted,
                keys,
            } = &**input
                && let (Some(l), Some(o)) =
                    (const_count(limit.as_ref()), const_count(offset.as_ref()))
                && let Some(l) = l
            {
                let sort = Sort::new(
                    build_node(sorted, budget)?,
                    keys.clone(),
                    Some(l.saturating_add(o.unwrap_or(0))),
                    budget,
                );
                return Ok(Box::new(Limit::new(
                    Box::new(sort),
                    limit.clone(),
                    offset.clone(),
                )));
            }
            Box::new(Limit::new(
                build_node(input, budget)?,
                limit.clone(),
                offset.clone(),
            ))
        }
        _ => unreachable!("checked above"),
    })
}

/// A LIMIT or OFFSET that is a non-negative integer constant: `Some(None)`
/// when absent or null (no limit), `None` when it needs evaluating.
fn const_count(e: Option<&Expr>) -> Option<Option<u64>> {
    match e {
        None => Some(None),
        Some(Expr::Literal {
            value: Datum::Null, ..
        }) => Some(None),
        Some(Expr::Literal {
            value: Datum::Int8(n),
            ..
        }) if *n >= 0 => Some(Some(*n as u64)),
        Some(Expr::Literal {
            value: Datum::Int4(n),
            ..
        }) if *n >= 0 => Some(Some(*n as u64)),
        _ => None,
    }
}

/// Runs `op` to the end and returns every live row, for tests and the
/// oracle.
pub fn collect<'q>(op: &mut dyn Operator<'q>, cx: &Context<'q>) -> Result<Vec<Vec<Datum>>> {
    let mut rows = Vec::new();
    let mut b = Batch::empty();
    while op.next(cx, &mut b)? {
        for i in 0..b.rows() {
            rows.push(b.row(i));
        }
    }
    Ok(rows)
}

/// Rows per output batch.
pub(crate) const OUT_ROWS: usize = BATCH_ROWS;
