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
mod checked;
mod common;
mod crew;
mod cut;
mod each;
mod expand;
mod few;
mod fields;
mod first;
mod gate;
mod hash;
mod join;
mod lateral;
mod limit;
mod lock;
mod matching;
mod members;
mod memo;
mod nearest;
mod operator;
mod order;
mod places;
mod prefix;
mod project;
mod query;
mod ranges;
mod ranking;
mod ready;
mod recursion;
mod scan;
mod sort;
mod source;
mod tally;
mod wanted;
mod watch;
mod window;

use std::sync::Arc;

use crew::{Gather, Shared};

use crate::batch::BATCH_ROWS;
use crate::error::Result;
use crate::expr::Expr;
use crate::interrupt::Interrupt;
use crate::memory::MemoryBudget;
use crate::plan::{IndexRef, JoinKind, PhysicalPlan, SetCall};
use crate::scalar::eval::Env;
use crate::types::{Field, Schema};

pub use agg::{HashAggregate, merges};
pub use append::Append;
pub use basic::{Filter, ValuesOp};
pub(crate) use checked::{Again, Node, check};
pub use crew::{Crew, Help, Helpers, Known, Part, Pool};
pub use cut::Cut;
pub use expand::Expand;
pub use join::Join;
use lateral::Lateral;
pub use limit::Limit;
pub use lock::LockRows;
pub use matching::{Matching, reads};
pub use nearest::Nearest;
pub use operator::{BoxedOp, Operator};
use places::Places;
pub use project::Project;
pub use query::{Run, Settings, collect, run_query};
pub use ranking::Ranking;
pub use ready::Ready;
pub use scan::{Access, Scan, sole_row};
pub use sort::Sort;
pub use source::{
    Found, KeyEnd, Matched, Near, Pieces, RowCursor, Rows, Sought, TableSource, ToLock,
};
use tally::Tally;
pub use tally::{Gave, Learns, Piece};
pub use wanted::{Lacked, Wanted, WantedKeys};
pub use watch::{Seen, Told, Watch};
pub use window::Window;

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

/// Builds `plan` into operators that keep rows against `budget`.
pub fn build(plan: &PhysicalPlan, budget: &MemoryBudget) -> Result<BoxedOp> {
    build_shared(plan, &check(plan)?, budget, (None, Eyes::default()))
}

/// Who looks at what operators do.
#[derive(Clone, Copy, Default)]
pub(crate) struct Eyes<'a> {
    watch: Option<&'a Watch>,
    tally: Option<&'a Tally>,
}

/// Builds `plan`, checked as `node`, for helpers to take part in if `shared`
/// says so, and looked at by whom it says.
pub(crate) fn build_shared(
    plan: &PhysicalPlan,
    node: &Node,
    budget: &MemoryBudget,
    (shared, eyes): (Option<&Arc<Shared>>, Eyes<'_>),
) -> Result<BoxedOp> {
    Building {
        budget,
        shared,
        eyes,
        step: &[],
    }
    .whole(plan, node)
}

/// What operators are built with.
#[derive(Clone, Copy)]
struct Building<'a> {
    budget: &'a MemoryBudget,
    shared: Option<&'a Arc<Shared>>,
    /// The init values that differ from step to step of the recursion that this is a step of.
    step: &'a [usize],
    eyes: Eyes<'a>,
}

impl Building<'_> {
    /// Whether `plan` may be read again in the next step of a recursion, and then gives the same
    /// rows.
    fn repeats(self, plan: &PhysicalPlan) -> Option<bool> {
        (!self.step.is_empty()).then(|| !common::reads(plan, self.step))
    }

    /// Operators read by one that others do not run copies of.
    fn whole(self, plan: &PhysicalPlan, node: &Node) -> Result<BoxedOp> {
        let op = build_node(plan, node, self)?;
        Ok(match self.shared {
            // The rows of a step are few as a rule, and its operators are read again.
            Some(shared) if self.repeats(plan) != Some(false) && crew::spreads(plan) => {
                Box::new(Gather::new(op, shared))
            }
            _ => op,
        })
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
    (with, repeats): (Building<'_>, Option<bool>),
) -> BoxedOp {
    let (gate, cond) = match cond.clone() {
        Some(c) if matches!(kind, JoinKind::Inner | JoinKind::Semi) => gate::split(c),
        c => (Vec::new(), c),
    };
    let j: BoxedOp = Box::new(
        Join::new(left, right, kind, keys, cond, schema, with.budget)
            .with_helpers(with.shared)
            .repeating(repeats),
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
    index: Option<(&IndexRef, usize, bool)>,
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

/// The operator of `plan`, checked as `node`, a scan of a table or of a range of an index; the rows of
/// some keys are found by the index, with so many values of the range ([`PhysicalPlan::Keyed`]).
fn rows(plan: &PhysicalPlan, node: &Node, index: Option<(&IndexRef, usize, bool)>) -> BoxedOp {
    let (access, projection, filter) = match plan {
        PhysicalPlan::SeqScan {
            projection, filter, ..
        } => (Access::All, projection, filter),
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
            (access, projection, filter)
        }
        _ => unreachable!("checked above"),
    };
    scan(node, access, projection, filter, index)
}

/// Builds `plan`, checked as `node`.
fn build_node(plan: &PhysicalPlan, node: &Node, with: Building<'_>) -> Result<BoxedOp> {
    let op = build_op(plan, node, with)?;
    let op = match with.eyes.tally {
        Some(t) => t.over(plan, op),
        None => op,
    };
    Ok(match with.eyes.watch {
        Some(w) => w.over(plan, op),
        None => op,
    })
}

fn build_op(plan: &PhysicalPlan, node: &Node, with: Building<'_>) -> Result<BoxedOp> {
    let schema = Arc::clone(&node.schema);
    let budget = with.budget;
    let child = |i: usize, p: &PhysicalPlan| build_node(p, &node.children[i], with);
    let whole = |i: usize, p: &PhysicalPlan| with.whole(p, &node.children[i]);
    Ok(match plan {
        PhysicalPlan::Values { rows, .. } => Box::new(ValuesOp::new(schema, rows.clone())),
        PhysicalPlan::SeqScan { .. } | PhysicalPlan::IndexScan { .. } => rows(plan, node, None),
        PhysicalPlan::Keyed {
            input,
            pins,
            index,
            only,
            ..
        } => rows(input, &node.children[0], Some((index, *pins, *only))),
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
            (with, with.repeats(right)),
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
            (with, with.repeats(right)),
        ),
        PhysicalPlan::Filter { input, predicate } => {
            Box::new(Filter::new(child(0, input)?, predicate.clone()))
        }
        PhysicalPlan::Project { input, .. } => {
            let mut input = child(0, input)?;
            let Some(list) = &node.list else {
                unreachable!("made when the plan was checked")
            };
            fields::tell(&mut input, list.exprs());
            Box::new(Project::of(input, Arc::clone(list), schema))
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
            let inputs = inputs.collect::<Result<_>>()?;
            Box::new(Append::new(inputs, schema, !with.step.is_empty()))
        }
        PhysicalPlan::Common { index, .. } => Box::new(common::CommonScan::new(*index, schema)),
        PhysicalPlan::HashAggregate {
            input,
            group_by,
            aggs,
        } => {
            let keys = group_by.iter().map(|(e, _)| e);
            let funcs = aggs.iter().map(|(a, _)| a);
            let parts = agg::adds_up(keys.clone(), funcs.clone(), &node.children[0].schema)?;
            let repeats = with.repeats(plan);
            let helps = parts && crew::spreads(input) && repeats != Some(false);
            let shared = with.shared.filter(|_| helps);
            let mut input = match shared {
                Some(_) => child(0, input)?,
                None => whole(0, input)?,
            };
            let read = keys.clone().chain(funcs.clone().flat_map(fields::of_agg));
            fields::tell(&mut input, read);
            let (keys, funcs) = (keys.cloned().collect(), funcs.cloned().collect());
            let agg = HashAggregate::new(input, keys, funcs, schema, budget)?;
            Box::new(agg.with_helpers(shared).repeating(repeats == Some(true)))
        }
        PhysicalPlan::Sort { input, keys } => {
            let sort = Sort::new(whole(0, input)?, keys.clone(), budget);
            let repeats = with.repeats(plan) == Some(true);
            Box::new(sort.with_helpers(with.shared).repeating(repeats))
        }
        PhysicalPlan::First { input, on } => {
            Box::new(first::First::new(whole(0, input)?, on.clone(), budget))
        }
        PhysicalPlan::Gather { input } => {
            let of = &node.again[0];
            if let Some(watch) = with.eyes.watch {
                watch.copied(input, &of.plan);
            }
            let with = (with.shared.cloned(), with.eyes.watch.cloned());
            Box::new(Places::new(Arc::clone(of), schema, budget, with))
        }
        PhysicalPlan::Nearest { .. } | PhysicalPlan::Matching { .. } => {
            few::build(plan, node, budget, (with.shared, with.eyes.watch))
        }
        PhysicalPlan::Window {
            input,
            partition,
            order,
            frame,
            calls,
        } => {
            let input = whole(0, input)?;
            let funcs = calls.iter().map(|(f, _)| f.clone()).collect();
            Box::new(Window::new(
                input, partition, order, frame, funcs, schema, budget,
            ))
        }
        PhysicalPlan::Lateral {
            input,
            index,
            args,
            outer,
            ..
        } => Box::new(Lateral::new(
            child(0, input)?,
            (*index, args.clone()),
            *outer,
            schema,
        )),
        PhysicalPlan::LockRows { input, .. } => {
            let input = child(0, input)?;
            Box::new(LockRows::new(plan, input, &node.again[0], budget))
        }
        PhysicalPlan::Ranking { input, by, query } => {
            let of = (by.clone(), query.clone());
            Box::new(Ranking::new((whole(0, input)?, input), of, schema, budget))
        }
        PhysicalPlan::Limit {
            input,
            limit,
            offset,
        } => Box::new(Limit::new(whole(0, input)?, limit.clone(), offset.clone())),
        _ => unreachable!("checked above"),
    })
}

/// Rows per output batch.
pub(crate) const OUT_ROWS: usize = BATCH_ROWS;
