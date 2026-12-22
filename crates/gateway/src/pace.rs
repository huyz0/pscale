//! Which queries hand the thread over while they run.
//!
//! A query that may take long moves the other sessions' tasks off its thread first, which wakes
//! another thread and costs more than a small query does. The plan says only which ones may; how
//! long the last run took says whether this one is likely to, so that is kept with the plan.

use std::sync::Arc;

use pscale_exec::batch::Batch;
use pscale_exec::ops::{Ready, Run};
use pscale_exec::plan::{PhysicalPlan, Query};
use pscale_sql::plan::program::WRITTEN_ROWS;
use pscale_store::blocking;

use crate::error::Result;
use crate::service::Shared;

/// Microseconds of a run that other sessions can wait for: several times what handing them over
/// costs.
const QUICK: i64 = 200;

/// One run of a query, step by step.
pub(crate) struct Pace(Option<(Long, Arc<Shared>)>);

/// A run of a query that may take long.
struct Long {
    query: Arc<Ready>,
    /// Microseconds its steps have taken.
    spent: i64,
}

impl Long {
    /// Whether its next step is likely to be over before others miss the thread.
    fn is_short(&self) -> bool {
        self.query.is_quick() && self.spent <= QUICK
    }

    /// Notes a step of `took` microseconds, with `more` to come or none.
    fn stepped(&mut self, took: i64, more: bool) {
        self.spent += took;
        if self.spent > QUICK {
            self.query.set_quick(false);
        } else if !more {
            self.query.set_quick(true);
        }
    }
}

/// Whether `p` reads a whole table or keeps rows.
fn may_take_long(p: &PhysicalPlan) -> bool {
    match p {
        PhysicalPlan::SeqScan { table, .. } if table.id == WRITTEN_ROWS => false,
        PhysicalPlan::Values { .. }
        | PhysicalPlan::PkGet { .. }
        | PhysicalPlan::IndexScan { .. } => false,
        PhysicalPlan::Filter { input, .. }
        | PhysicalPlan::Project { input, .. }
        | PhysicalPlan::Limit { input, .. } => may_take_long(input),
        _ => true,
    }
}

impl Pace {
    pub(crate) fn new(query: &Arc<Ready>, node: &Arc<Shared>) -> Self {
        let q: &Query = query;
        let long = !q.init.is_empty() || may_take_long(&q.root);
        Pace(long.then(|| {
            let query = Arc::clone(query);
            (Long { query, spent: 0 }, Arc::clone(node))
        }))
    }

    /// The next batch of `run`; false at its end.
    pub(crate) fn step(&mut self, run: &mut Run, batch: &mut Batch) -> Result<bool> {
        let Some((long, node)) = &mut self.0 else {
            return Ok(run.next(batch)?);
        };
        let start = node.now();
        let more = if long.is_short() {
            run.next(batch)?
        } else {
            blocking(|| run.next(batch))?
        };
        long.stepped(node.now() - start, more);
        Ok(more)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_is_short_if_all_of_the_last_one_was() {
        let query = Arc::new(Ready::new(Query {
            root: PhysicalPlan::Values {
                rows: Vec::new(),
                schema: Default::default(),
            },
            init: Vec::new(),
        }));
        let run = |steps: &[(i64, bool)]| {
            let query = Arc::clone(&query);
            let mut long = Long { query, spent: 0 };
            let step = |&(took, more)| {
                let short = long.is_short();
                long.stepped(took, more);
                short
            };
            steps.iter().map(step).collect::<Vec<_>>()
        };
        let small = [(150, true), (50, false)];
        assert_eq!(run(&small), [false, false], "nothing is known of it");
        assert_eq!(run(&small), [true, true]);
        assert_eq!(run(&[(10, true)]), [true], "left before its end");
        let grown = [(150, true), (51, true), (1, false)];
        assert_eq!(run(&grown), [true, true, false]);
        assert_eq!(run(&small), [false, false], "the last one was long");
        assert_eq!(run(&[(201, true), (1, false)]), [true, false]);
        assert_eq!(run(&[(1, false)]), [false]);
        assert_eq!(run(&[(1, false)]), [true]);
    }
}
