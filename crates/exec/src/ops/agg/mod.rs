//! `GROUP BY`, aggregates and `DISTINCT`: Postgres's `HashAggregate`.
//! Every input batch is hashed a column at a time, each live row probed
//! into the group table, new groups' keys appended to the key columns in
//! one go, then each aggregate's state updated over the batch's group
//! numbers. Output is the groups in the order first seen (Postgres's hash
//! order differs; SQL promises none). A plain aggregate has one group and
//! gives one row even over no input. Memory is held against the budget
//! (`53200` when it runs out).

mod accum;
mod copied;
mod distinct;
#[cfg(test)]
mod distinct_tests;
mod framed;
#[cfg(test)]
mod framed_tests;
mod gather;
mod groups;
mod jsons;
mod merge;
mod one;
mod ordered;
mod parts;
mod pick;
mod reserve;
mod seen;
mod single;
mod slide;
#[cfg(test)]
mod slide_tests;
mod spans;
mod spread;
mod state;
#[cfg(test)]
mod state_tests;
mod table;
mod vectors;

pub use merge::merges;

use std::sync::Arc;

use super::crew::Shared;
use super::{BoxedOp, Context, OUT_ROWS, Operator};
use crate::batch::{Batch, Column};
use crate::error::Result;
use crate::eval::eval;
use crate::expr::{AggExpr, Expr};
use crate::memory::MemoryBudget;
use crate::types::Schema;
use groups::{Groups, Shape};

pub(super) use distinct::Distinct;
pub(super) use framed::{Framed, Reads, Takes};
pub(super) use parts::adds_up;
pub(super) use seen::Seen;
pub(super) use table::GroupTable;

/// The hash aggregate operator.
pub struct HashAggregate {
    input: BoxedOp,
    groups: Groups,
    budget: MemoryBudget,
    /// What helpers need, if they may take part.
    shared: Option<Arc<Shared>>,
    range: Vec<u32>,
    absorbed: bool,
    at: usize,
    /// In a recursion, whether each step gives it the same rows.
    repeats: bool,
}

impl HashAggregate {
    /// Groups `input` by `group_by` and computes `aggs`; `schema` is the
    /// node's output.
    pub fn new(
        input: BoxedOp,
        group_by: Vec<Expr>,
        aggs: Vec<AggExpr>,
        schema: impl Into<Arc<Schema>>,
        budget: &MemoryBudget,
    ) -> Result<HashAggregate> {
        let shape = Arc::new(Shape {
            group_by,
            aggs,
            input: Arc::clone(input.schema()),
            schema: schema.into(),
            hash_mask: u64::MAX,
        });
        Ok(HashAggregate {
            input,
            groups: Groups::new(&shape, budget)?,
            budget: budget.clone(),
            shared: None,
            range: Vec::new(),
            absorbed: false,
            at: 0,
            repeats: false,
        })
    }

    /// Says that each step of a recursion gives it the same rows, if `repeats`.
    pub(crate) fn repeating(mut self, repeats: bool) -> HashAggregate {
        self.repeats = repeats;
        self
    }

    /// Lets helpers aggregate parts of the input, which must be such that
    /// they may ([`adds_up`]).
    pub(crate) fn with_helpers(mut self, shared: Option<&Arc<Shared>>) -> HashAggregate {
        self.shared = shared.cloned();
        self
    }

    /// Keeps only the hash bits in `mask`, so that distinct keys collide.
    #[cfg(test)]
    pub(crate) fn with_hash_mask(mut self, mask: u64) -> HashAggregate {
        let shape = Arc::get_mut(&mut self.groups.shape).expect("nobody shares it yet");
        shape.hash_mask = mask;
        self
    }
}

impl Operator for HashAggregate {
    fn schema(&self) -> &Arc<Schema> {
        &self.groups.shape.schema
    }

    fn rest(&mut self) {
        self.input.rest();
    }

    fn again(&mut self) -> bool {
        self.at = 0;
        if self.absorbed && self.repeats {
            return true;
        }
        self.absorbed = false;
        let Ok(groups) = Groups::new(&self.groups.shape, &self.budget) else {
            return false;
        };
        self.groups = groups;
        self.input.again()
    }

    fn next(&mut self, cx: &Context<'_>, out: &mut Batch) -> Result<bool> {
        cx.check()?;
        if !self.absorbed {
            self.absorb(cx)?;
            self.absorbed = true;
        }
        let g = &self.groups;
        let total = g.len();
        if self.at >= total {
            return Ok(false);
        }
        let to = (self.at + OUT_ROWS).min(total);
        self.range.clear();
        self.range.extend(self.at as u32..to as u32);
        let columns: Vec<Column> = g.keys.iter().map(|k| k.gather(&self.range)).collect();
        let n_keys = columns.len();
        // Direct arguments are of the group: its keys are all they may read.
        let keyed = Batch::new(columns, to - self.at);
        let direct = |a: &AggExpr| {
            let args = a.direct.iter().map(|e| {
                let all = keyed.live();
                eval(e, &keyed, all, &cx.env)?.into_column(keyed.len, all, &cx.env)
            });
            args.collect::<Result<Vec<_>>>()
        };
        let mut results = Vec::with_capacity(g.states.len());
        for (i, s) in g.states.iter().enumerate() {
            let ty = g.shape.schema[n_keys + i].ty;
            let all = g.gathered[i].as_ref();
            let direct = direct(&g.shape.aggs[i])?;
            let whole = all.map(|g| g.finish(self.at, to, &direct, ty, &cx.env, &self.budget));
            results.push(match whole.transpose()?.flatten() {
                Some(c) => c,
                None => s.finish(self.at, to, ty)?,
            });
        }
        let mut columns = keyed.columns;
        columns.append(&mut results);
        *out = Batch::new(columns, to - self.at);
        self.at = to;
        Ok(true)
    }
}
