//! The rows of a plan made in several places, each of what lies there (decision OQ-108).

use std::sync::Arc;

use super::crew::Shared;
use super::{
    Again, BoxedOp, Context, Eyes, Operator, Pieces, Rows, TableSource, Watch, build_shared,
};
use crate::batch::Batch;
use crate::error::Result;
use crate::memory::MemoryBudget;
use crate::plan::code::Constants;
use crate::scalar::eval::Env;
use crate::types::{Datum, Schema};

/// First what is made here, then what others made meanwhile, one place after the other.
pub(super) struct Places {
    plan: Arc<Again>,
    schema: Arc<Schema>,
    budget: MemoryBudget,
    with: (Option<Arc<Shared>>, Option<Watch>),
    /// None before the first batch.
    state: Option<State>,
}

struct State {
    /// What makes those that are made here, and its tables if they are not the query's.
    here: Option<(BoxedOp, Option<Arc<dyn TableSource + Send + Sync>>)>,
    /// The last is read first.
    there: Vec<Box<dyn Rows>>,
}

impl Constants for Env<'_> {
    fn param(&self, index: u32) -> Option<Datum> {
        self.params.get((index as usize).checked_sub(1)?).cloned()
    }

    fn init(&self, index: usize) -> Option<Datum> {
        // One that fails is for the row that asks for it to raise, if any does.
        self.init.get(index).ok()
    }
}

impl Places {
    pub(super) fn new(
        plan: Arc<Again>,
        schema: Arc<Schema>,
        budget: &MemoryBudget,
        with: (Option<Arc<Shared>>, Option<Watch>),
    ) -> Self {
        Places {
            plan,
            schema,
            budget: budget.clone(),
            with,
            state: None,
        }
    }

    fn begin(&self, cx: &Context<'_>) -> Result<State> {
        let build = |shared: Option<&Arc<Shared>>| {
            let eyes = Eyes {
                watch: self.with.1.as_ref(),
                // Others make some of its rows, and tell no counts.
                tally: None,
            };
            build_shared(
                &self.plan.plan,
                &self.plan.node,
                &self.budget,
                (shared, eyes),
            )
        };
        let shared = self.with.0.as_ref();
        let Some(Pieces { here, mut there }) = cx.source.pieces(&self.plan.plan, &cx.env)? else {
            return Ok(State {
                here: Some((build(shared)?, None)),
                there: Vec::new(),
            });
        };
        there.reverse();
        let here = here.map(|source| {
            let shared = shared.map(|s| Arc::new(s.over(&source)));
            Ok((build(shared.as_ref())?, Some(source)))
        });
        Ok(State {
            here: here.transpose()?,
            there,
        })
    }
}

impl Operator for Places {
    fn schema(&self) -> &Arc<Schema> {
        &self.schema
    }

    fn next(&mut self, cx: &Context<'_>, out: &mut Batch) -> Result<bool> {
        if self.state.is_none() {
            self.state = Some(self.begin(cx)?);
        }
        let Some(state) = &mut self.state else {
            return Ok(false);
        };
        if let Some((op, source)) = &mut state.here {
            let own = Context {
                env: cx.env,
                source: source.as_ref().map_or(cx.source, |s| &**s),
                interrupt: cx.interrupt,
            };
            if op.next(&own, out)? {
                return Ok(true);
            }
            state.here = None;
        }
        while let Some(rows) = state.there.last_mut() {
            cx.check()?;
            if rows.next(out)? {
                return Ok(true);
            }
            state.there.pop();
        }
        Ok(false)
    }

    fn rest(&mut self) {
        if let Some(State {
            here: Some((op, _)),
            ..
        }) = &mut self.state
        {
            op.rest();
        }
    }

    fn again(&mut self) -> bool {
        self.state = None;
        true
    }
}

#[cfg(test)]
mod tests;
