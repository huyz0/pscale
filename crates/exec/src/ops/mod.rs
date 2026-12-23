//! Operators: a physical plan built into a tree of pull-based operators,
//! each handing out batches of up to [`BATCH_ROWS`] rows (OQ-53).
//!
//! [`build`] checks the whole plan first: a node, expression or type the
//! executor does not run yet fails with `0A000` before any row is read
//! (AC-76). Rows come from a [`TableSource`], which hands out row values
//! (see [`crate::row`]) for a table as of the query's snapshot.

mod agg;
mod basic;
mod crew;
mod expand;
mod gate;
mod hash;
mod join;
mod limit;
mod order;
mod prefix;
mod query;
mod scan;
mod sort;
mod source;

use std::sync::Arc;

use crew::{Gather, Shared};

use crate::batch::{BATCH_ROWS, Batch};
use crate::error::{ExecError, Result};
use crate::expr::Expr;
use crate::interrupt::Interrupt;
use crate::memory::MemoryBudget;
use crate::plan::{JoinKind, PhysicalPlan, SetCall, TableRef};
use crate::scalar::eval::Env;
use crate::types::{Datum, Field, Schema};

pub use agg::HashAggregate;
pub use basic::{Filter, Project, ValuesOp};
pub use crew::{Crew, Help, Helpers, Known, Part, Pool};
pub use expand::Expand;
pub use join::Join;
pub use limit::Limit;
pub use query::{Ready, Run, Settings, run_query};
pub use scan::{Access, Scan};
pub use sort::Sort;
pub use source::{KeyEnd, RowCursor, TableSource};

/// What every operator reads while running: parameters, init values, the
/// table source and whether to stop.
pub struct Context<'a> {
    /// Parameters and init values for expressions.
    pub env: Env<'a>,
    /// Table rows.
    pub source: &'a dyn TableSource,
    /// Asked between batches; a query nobody can interrupt has none.
    pub interrupt: Option<&'a Interrupt>,
}

impl Context<'_> {
    /// Fails if the query was asked to stop.
    fn check(&self) -> Result<()> {
        self.interrupt.map_or(Ok(()), Interrupt::check)
    }
}

/// A running operator. It borrows nothing between calls, so a query can
/// be suspended and resumed, on another thread too.
pub trait Operator {
    /// The output columns.
    fn schema(&self) -> &Arc<Schema>;
    /// Fills `out` with the next batch and returns true, or returns false
    /// when done. `out` is the caller's: an operator overwrites all of it
    /// and reuses its buffers, so a pipeline allocates nothing per batch
    /// once warm. A batch may have no live rows.
    fn next(&mut self, cx: &Context<'_>, out: &mut Batch) -> Result<bool>;

    /// A copy to run over other parts of the scan that drives this operator,
    /// at the same time on another thread; none if its rows depend on more
    /// than a scan's row, or on something not computed yet.
    fn fork(&self, _known: &Known) -> Option<BoxedOp> {
        None
    }

    /// Cuts the rows the driving scan has not read into parts
    /// ([`RowCursor::split`]): `next` then returns false after the rows
    /// before them.
    fn split(&mut self) -> Result<Vec<Part>> {
        Ok(Vec::new())
    }

    /// Goes on with the rows of `part`, once `next` has returned false.
    fn feed(&mut self, _part: Part) {}
}

/// An operator tree ready to run.
pub type BoxedOp = Box<dyn Operator + Send>;

/// What building a plan's node needs that only its checked plan knows, kept so
/// that a plan run many times is checked once.
#[derive(Debug)]
pub(crate) struct Node {
    schema: Arc<Schema>,
    /// The table it reads.
    table: Option<Arc<TableRef>>,
    children: Vec<Node>,
}

/// Builds `plan` into operators that keep rows against `budget`.
pub fn build(plan: &PhysicalPlan, budget: &MemoryBudget) -> Result<BoxedOp> {
    build_shared(plan, &check(plan)?, budget, None)
}

/// Builds `plan`, checked as `node`, for helpers to take part in if `shared`
/// says so.
pub(crate) fn build_shared(
    plan: &PhysicalPlan,
    node: &Node,
    budget: &MemoryBudget,
    shared: Option<&Arc<Shared>>,
) -> Result<BoxedOp> {
    Building { budget, shared }.whole(plan, node)
}

/// What operators are built with.
#[derive(Clone, Copy)]
struct Building<'a> {
    budget: &'a MemoryBudget,
    shared: Option<&'a Arc<Shared>>,
}

impl Building<'_> {
    /// Operators read by one that others do not run copies of.
    fn whole(self, plan: &PhysicalPlan, node: &Node) -> Result<BoxedOp> {
        let op = build_node(plan, node, self)?;
        Ok(match self.shared {
            Some(shared) if crew::spreads(plan) => Box::new(Gather::new(op, shared)),
            _ => op,
        })
    }
}

/// Every node is one the executor runs.
pub(crate) fn check(plan: &PhysicalPlan) -> Result<Node> {
    let schema = plan.schema()?;
    match plan {
        PhysicalPlan::Values { .. }
        | PhysicalPlan::SeqScan { .. }
        | PhysicalPlan::IndexScan { .. }
        | PhysicalPlan::PkGet { .. }
        | PhysicalPlan::Filter { .. }
        | PhysicalPlan::Project { .. }
        | PhysicalPlan::Expand { .. }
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
    let table = match plan {
        PhysicalPlan::SeqScan { table, .. }
        | PhysicalPlan::IndexScan { table, .. }
        | PhysicalPlan::PkGet { table, .. } => Some(table),
        _ => None,
    };
    let children = plan.children().into_iter().map(check);
    Ok(Node {
        schema: Arc::new(schema),
        table: table.cloned().map(Arc::new),
        children: children.collect::<Result<_>>()?,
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

/// A join. Of an inner or semi join's condition, the conjuncts over no
/// column gate the join, tested once before either side is read, as
/// Postgres's planner makes them a gating `Result` (`create_gating_plan`);
/// an outer or anti join keeps them, as every left row is still emitted.
fn join(
    left: BoxedOp,
    right: BoxedOp,
    kind: JoinKind,
    keys: Vec<(Expr, Expr)>,
    cond: &Option<Expr>,
    schema: Arc<Schema>,
    budget: &MemoryBudget,
) -> BoxedOp {
    let (gate, cond) = match cond.clone() {
        Some(c) if matches!(kind, JoinKind::Inner | JoinKind::Semi) => gate::split(c),
        c => (Vec::new(), c),
    };
    let j: BoxedOp = Box::new(Join::new(left, right, kind, keys, cond, schema, budget));
    if gate.is_empty() {
        j
    } else {
        Box::new(Filter::new(j, Expr::And(gate)))
    }
}

/// Sets of rows over `input`, whose kept columns and their arguments are
/// projected first.
fn expand(
    input: BoxedOp,
    carry: &[usize],
    sets: &[SetCall],
    how: (bool, bool, Option<Expr>),
    schema: Arc<Schema>,
) -> Result<BoxedOp> {
    let below = Arc::clone(input.schema());
    let args: Vec<Expr> = (carry.iter().map(|&i| Expr::Column(i)))
        .chain(sets.iter().flat_map(|s| s.args.iter().cloned()))
        .collect();
    let read: Schema = (args.iter())
        .map(|e| Ok(Field::new("", e.ty(&below)?, true)))
        .collect::<Result<_>>()?;
    let calls = sets.iter().map(|s| (s.func, s.args.len(), s.cols.len()));
    let input = Box::new(Project::new(input, args, read));
    Ok(Box::new(Expand::new(
        input,
        carry.len(),
        calls,
        how,
        schema,
    )))
}

/// A scan. A pushed-down qual over no column gates it, as a join's does.
fn scan(node: &Node, access: Access, projection: &[usize], filter: &Option<Expr>) -> BoxedOp {
    let table = node.table.clone().expect("a scan's node has its table");
    let (gate, filter) = match filter.clone().map(gate::split) {
        Some((gate, rows)) => (gate, rows),
        None => (Vec::new(), None),
    };
    let scan = Box::new(Scan::new(
        table,
        access,
        projection.to_vec(),
        filter,
        Arc::clone(&node.schema),
    ));
    if gate.is_empty() {
        scan
    } else {
        Box::new(Filter::new(scan, Expr::And(gate)))
    }
}

/// Builds `plan`, checked as `node`.
fn build_node(plan: &PhysicalPlan, node: &Node, with: Building<'_>) -> Result<BoxedOp> {
    let schema = Arc::clone(&node.schema);
    let budget = with.budget;
    let child = |i: usize, p: &PhysicalPlan| build_node(p, &node.children[i], with);
    let whole = |i: usize, p: &PhysicalPlan| with.whole(p, &node.children[i]);
    Ok(match plan {
        PhysicalPlan::Values { rows, .. } => Box::new(ValuesOp::new(schema, rows.clone())),
        PhysicalPlan::SeqScan {
            projection, filter, ..
        } => scan(node, Access::All, projection, filter),
        PhysicalPlan::IndexScan {
            index,
            lo,
            hi,
            projection,
            filter,
            ..
        } => {
            let access = Access::Range {
                index: index.clone(),
                lo: lo.clone(),
                hi: hi.clone(),
            };
            scan(node, access, projection, filter)
        }
        PhysicalPlan::PkGet {
            key,
            projection,
            filter,
            ..
        } => scan(node, Access::Key(key.clone()), projection, filter),
        PhysicalPlan::HashJoin {
            left,
            right,
            kind,
            keys,
            residual,
        } => join(
            child(0, left)?,
            whole(1, right)?,
            *kind,
            keys.clone(),
            residual,
            schema,
            budget,
        ),
        PhysicalPlan::NestedLoopJoin {
            left,
            right,
            kind,
            predicate,
        } => join(
            child(0, left)?,
            whole(1, right)?,
            *kind,
            Vec::new(),
            predicate,
            schema,
            budget,
        ),
        PhysicalPlan::Filter { input, predicate } => {
            Box::new(Filter::new(child(0, input)?, predicate.clone()))
        }
        PhysicalPlan::Project { input, exprs } => Box::new(Project::new(
            child(0, input)?,
            exprs.iter().map(|(e, _)| e.clone()).collect(),
            schema,
        )),
        PhysicalPlan::Expand {
            input,
            carry,
            sets,
            ordinality,
            outer,
            on,
        } => expand(
            child(0, input)?,
            carry,
            sets,
            (ordinality.is_some(), *outer, on.clone()),
            schema,
        )?,
        PhysicalPlan::HashAggregate {
            input,
            group_by,
            aggs,
        } => {
            let keys = group_by.iter().map(|(e, _)| e);
            let funcs = aggs.iter().map(|(a, _)| a);
            let parts = agg::adds_up(keys.clone(), funcs.clone(), &node.children[0].schema)?;
            let shared = with.shared.filter(|_| parts && crew::spreads(input));
            let input = match shared {
                Some(_) => child(0, input)?,
                None => whole(0, input)?,
            };
            let (keys, funcs) = (keys.cloned().collect(), funcs.cloned().collect());
            let agg = HashAggregate::new(input, keys, funcs, schema, budget)?;
            Box::new(agg.with_helpers(shared))
        }
        PhysicalPlan::Sort { input, keys } => {
            Box::new(Sort::new(whole(0, input)?, keys.clone(), None, budget))
        }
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
                    with.whole(sorted, &node.children[0].children[0])?,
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
            Box::new(Limit::new(whole(0, input)?, limit.clone(), offset.clone()))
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
        _ => None,
    }
}

/// Runs `op` to the end and returns every live row, for tests and the
/// oracle.
pub fn collect(op: &mut dyn Operator, cx: &Context<'_>) -> Result<Vec<Vec<Datum>>> {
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
