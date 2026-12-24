//! Operators: a physical plan built into a tree of pull-based operators,
//! each handing out batches of up to [`BATCH_ROWS`] rows (OQ-53).
//!
//! [`build`] checks the whole plan first: a node, expression or type the
//! executor does not run yet fails with `0A000` before any row is read
//! (AC-76). Rows come from a [`TableSource`], which hands out row values
//! (see [`crate::row`]) for a table as of the query's snapshot.

mod agg;
mod append;
mod basic;
mod crew;
mod cut;
mod expand;
mod fields;
mod gate;
mod hash;
mod join;
mod limit;
mod order;
mod prefix;
mod project;
mod query;
mod ranges;
mod scan;
mod sort;
mod source;
mod wanted;

use std::sync::Arc;

use crew::{Gather, Shared};

use crate::batch::{BATCH_ROWS, Batch};
use crate::error::{ExecError, Result};
use crate::expr::Expr;
use crate::interrupt::Interrupt;
use crate::memory::MemoryBudget;
use crate::plan::{IndexRef, JoinKind, PhysicalPlan, SetCall, TableRef};
use crate::scalar::eval::Env;
use crate::types::{Datum, Field, Schema};

pub use agg::HashAggregate;
pub use append::Append;
pub use basic::{Filter, ValuesOp};
pub use crew::{Crew, Help, Helpers, Known, Part, Pool};
pub use cut::Cut;
pub use expand::Expand;
pub use join::Join;
pub use limit::Limit;
pub use project::Project;
pub use query::{Ready, Run, Settings, run_query};
pub use scan::{Access, Scan, sole_row};
pub use sort::Sort;
pub use source::{KeyEnd, RowCursor, TableSource};
pub use wanted::{Wanted, WantedKeys};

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

    /// Has the cursors below it rest ([`RowCursor::rest`]) until the next batch is asked for.
    fn rest(&mut self);

    /// The reader will likely stop after `rows` rows; asked before the first
    /// batch. An operator that gives a row for each of its input passes it on.
    fn expect(&mut self, _rows: usize) {}

    /// Whether [`Operator::only`] would find rows by their keys: an index of
    /// the table below begins with some of these output columns.
    fn finds(&self, _columns: &[Option<usize>]) -> bool {
        false
    }

    /// Starts over, whatever batches it gave, and gives the rows with one of
    /// `keys`, in any order and maybe others too. Only if it
    /// [`finds`](Operator::finds) them.
    fn only(&mut self, _keys: &Wanted) -> Result<()> {
        Ok(())
    }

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

    /// Says, before the first batch, that no more than the first `rows` rows will be asked for
    /// (Postgres's `ExecSetTupleBound`): a sort then keeps no others.
    fn bound(&mut self, _rows: u64) {}

    /// Says, between batches, that rows outside `cut` are no longer wanted. They may still come:
    /// an operator that cannot tell, or that would have to fail on such a row, takes no notice.
    fn cut(&mut self, _cut: Cut) {}

    /// Says, before the first batch, that of the `jsonb` documents in output column `column` only the fields
    /// that `names` name are read (a key, or an object with those keys). The others may be left out.
    fn fields(&mut self, _column: usize, _names: Vec<Expr>) {}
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
        | PhysicalPlan::IndexProbe { .. }
        | PhysicalPlan::PkGet { .. }
        | PhysicalPlan::Keyed { .. }
        | PhysicalPlan::Filter { .. }
        | PhysicalPlan::Project { .. }
        | PhysicalPlan::Expand { .. }
        | PhysicalPlan::Append { .. }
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
        | PhysicalPlan::IndexProbe { table, .. }
        | PhysicalPlan::PkGet { table, .. } => Some(table),
        _ => None,
    };
    let children = plan.children().into_iter().map(check);
    let children: Vec<Node> = children.collect::<Result<_>>()?;
    if matches!(plan, PhysicalPlan::Append { .. }) {
        append::fits(children.iter().map(|c| &c.schema[..]), &schema)?;
    }
    Ok(Node {
        schema: Arc::new(schema),
        table: table.cloned().map(Arc::new),
        children,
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
    with: Building<'_>,
) -> BoxedOp {
    let (gate, cond) = match cond.clone() {
        Some(c) if matches!(kind, JoinKind::Inner | JoinKind::Semi) => gate::split(c),
        c => (Vec::new(), c),
    };
    let j: BoxedOp = Box::new(
        Join::new(left, right, kind, keys, cond, schema, with.budget).with_helpers(with.shared),
    );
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
fn scan(
    node: &Node,
    access: Access,
    projection: &[usize],
    filter: &Option<Expr>,
    index: Option<(&IndexRef, bool)>,
) -> BoxedOp {
    let table = node.table.clone().expect("a scan's node has its table");
    let (gate, filter) = match filter.clone().map(gate::split) {
        Some((gate, rows)) => (gate, rows),
        None => (Vec::new(), None),
    };
    let scan = Box::new(
        Scan::new(
            table,
            access,
            projection.to_vec(),
            filter,
            Arc::clone(&node.schema),
        )
        .keyed(index),
    );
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
        } => scan(node, Access::All, projection, filter, None),
        PhysicalPlan::Keyed {
            input, index, only, ..
        } => match &**input {
            PhysicalPlan::SeqScan {
                projection, filter, ..
            } => scan(
                &node.children[0],
                Access::All,
                projection,
                filter,
                Some((index, *only)),
            ),
            _ => unreachable!("checked above"),
        },
        PhysicalPlan::IndexScan {
            index,
            lo,
            hi,
            not_null,
            backward,
            ordered,
            projection,
            filter,
            ..
        } => {
            let access = Access::Range {
                index: index.clone(),
                lo: lo.clone(),
                hi: hi.clone(),
                not_null: *not_null,
                backward: *backward,
                ordered: *ordered,
            };
            scan(node, access, projection, filter, None)
        }
        PhysicalPlan::IndexProbe {
            index,
            key,
            backward,
            ordered,
            projection,
            filter,
            ..
        } => {
            let access = Access::Probe {
                index: index.clone(),
                key: key.clone(),
                backward: *backward,
                ordered: *ordered,
            };
            scan(node, access, projection, filter, None)
        }
        PhysicalPlan::PkGet {
            key,
            projection,
            filter,
            ..
        } => scan(node, Access::Key(key.clone()), projection, filter, None),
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
            with,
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
            with,
        ),
        PhysicalPlan::Filter { input, predicate } => {
            Box::new(Filter::new(child(0, input)?, predicate.clone()))
        }
        PhysicalPlan::Project { input, exprs } => {
            let mut input = child(0, input)?;
            let exprs: Vec<Expr> = exprs.iter().map(|(e, _)| e.clone()).collect();
            fields::tell(&mut input, &exprs);
            Box::new(Project::new(input, exprs, schema))
        }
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
        PhysicalPlan::Append { inputs, .. } => {
            let inputs = inputs.iter().enumerate().map(|(i, p)| whole(i, p));
            Box::new(Append::new(inputs.collect::<Result<_>>()?, schema))
        }
        PhysicalPlan::HashAggregate {
            input,
            group_by,
            aggs,
        } => {
            let keys = group_by.iter().map(|(e, _)| e);
            let funcs = aggs.iter().map(|(a, _)| a);
            let parts = agg::adds_up(keys.clone(), funcs.clone(), &node.children[0].schema)?;
            let shared = with.shared.filter(|_| parts && crew::spreads(input));
            let mut input = match shared {
                Some(_) => child(0, input)?,
                None => whole(0, input)?,
            };
            let read = keys.clone().chain(funcs.clone().flat_map(fields::of_agg));
            fields::tell(&mut input, read);
            let (keys, funcs) = (keys.cloned().collect(), funcs.cloned().collect());
            let agg = HashAggregate::new(input, keys, funcs, schema, budget)?;
            Box::new(agg.with_helpers(shared))
        }
        PhysicalPlan::Sort { input, keys } => {
            let sort = Sort::new(whole(0, input)?, keys.clone(), budget);
            Box::new(sort.with_helpers(with.shared))
        }
        PhysicalPlan::Limit {
            input,
            limit,
            offset,
        } => Box::new(Limit::new(whole(0, input)?, limit.clone(), offset.clone())),
        _ => unreachable!("checked above"),
    })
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
