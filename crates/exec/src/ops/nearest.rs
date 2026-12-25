//! `ORDER BY` a distance under a `LIMIT`, by an index: the same sort, of rows that the index says are
//! near instead of all. The rows, the conditions on them and their distances are the table's, so all
//! that the index decides is which rows are looked at. Where other indexes find the rows that meet the
//! conditions, and these are few, they are all looked at.

use std::sync::Arc;

use super::crew::Shared;
use super::few::{Few, First, Kept, table};
use super::{Again, BoxedOp, Context, Operator, build_shared};
use crate::batch::Batch;
use crate::error::Result;
use crate::expr::Expr;
use crate::memory::MemoryBudget;
use crate::plan::NearRef;
use crate::scalar::eval::eval_row;
use crate::types::{Datum, Schema};

/// How much larger each round may be than the one before.
const LEAP: usize = 16;

/// [`crate::plan::PhysicalPlan::Nearest`].
pub struct Nearest {
    /// The sort of all rows, and by another path.
    sort: Arc<Again>,
    path: Option<Arc<Again>>,
    index: NearRef,
    query: Expr,
    budget: MemoryBudget,
    shared: Option<Arc<Shared>>,
    /// How many rows will be asked for.
    rows: u64,
    /// The sort that gives them, once begun, and what it gave already.
    op: Option<BoxedOp>,
    given: Kept,
}

impl Nearest {
    pub(crate) fn new(
        (sort, path): (Arc<Again>, Option<Arc<Again>>),
        (index, query): (NearRef, Expr),
        budget: &MemoryBudget,
        shared: Option<&Arc<Shared>>,
    ) -> Nearest {
        Nearest {
            sort,
            path,
            index,
            query,
            budget: budget.clone(),
            shared: shared.cloned(),
            rows: u64::MAX,
            op: None,
            given: Kept::new(budget),
        }
    }

    fn sort(&self, of: &Again, shared: Option<&Arc<Shared>>) -> Result<BoxedOp> {
        let mut op = build_shared(&of.plan, &of.node, &self.budget, (shared, None))?;
        op.bound(self.rows);
        Ok(op)
    }

    /// The sort of all rows that the conditions allow, if another index finds them and they are few.
    fn all(&mut self, cx: &Context<'_>) -> Result<Option<BoxedOp>> {
        let Some(path) = self.path.clone() else {
            return Ok(None);
        };
        let first = First::new(cx.source);
        let mut op = self.sort(&path, None)?;
        let cx = Context {
            source: &first,
            ..*cx
        };
        // A sort has read all of its input once it gives anything.
        self.given.keep(&mut op, &cx)?;
        if first.had_more() {
            self.given.clear()?;
            return Ok(None);
        }
        Ok(Some(op))
    }

    /// The sort of enough near rows; none if the index does not find them.
    fn near(&mut self, cx: &Context<'_>) -> Result<Option<BoxedOp>> {
        let Ok(wanted) = usize::try_from(self.rows) else {
            return Ok(None);
        };
        if wanted == 0 || wanted == usize::MAX {
            return Ok(None);
        }
        let query = eval_row(&self.query, &[], &cx.env)?;
        let sort = Arc::clone(&self.sort);
        let table = table(&sort.plan);
        let Some(table) = table.filter(|_| query != Datum::Null) else {
            return Ok(None);
        };
        let mut look = wanted;
        loop {
            cx.check()?;
            let found = cx.source.nearest(table, &self.index, &query, look)?;
            let Some(found) = found else {
                return Ok(None);
            };
            let few = Few::new(cx.source, found);
            let cx = Context {
                source: &few,
                ..*cx
            };
            let mut op = self.sort(&sort, None)?;
            let mut count = 0;
            while count < wanted
                && let Some(rows) = self.given.keep(&mut op, &cx)?
            {
                count += rows;
            }
            if count >= wanted {
                return Ok(Some(op));
            }
            self.given.clear()?;
            look = next(look, count, wanted);
        }
    }
}

/// How many rows to look at after `count` of `look` passed the conditions, of the `wanted` ones: as
/// many as that share says and some more, twice as many at least.
fn next(look: usize, count: usize, wanted: usize) -> usize {
    let share = look.saturating_mul(wanted) / count.max(1);
    let some_more = share.saturating_add(share / 4);
    some_more.clamp(look.saturating_mul(2), look.saturating_mul(LEAP))
}

impl Operator for Nearest {
    fn schema(&self) -> &Arc<Schema> {
        &self.sort.node.schema
    }

    fn next(&mut self, cx: &Context<'_>, out: &mut Batch) -> Result<bool> {
        if self.op.is_none() {
            let some = match self.all(cx)? {
                None => self.near(cx)?,
                all => all,
            };
            let every = self.path.as_ref().unwrap_or(&self.sort);
            self.op = Some(match some {
                Some(op) => op,
                None => self.sort(every, self.shared.as_ref())?,
            });
        }
        if self.given.give(out)? {
            return Ok(true);
        }
        self.op.as_mut().map_or(Ok(false), |op| op.next(cx, out))
    }

    fn rest(&mut self) {
        if let Some(op) = &mut self.op {
            op.rest();
        }
    }

    fn bound(&mut self, rows: u64) {
        self.rows = rows;
    }
}

#[cfg(test)]
mod tests {
    use super::next;

    #[test]
    fn a_round_is_as_large_as_the_share_that_passed_asks() {
        // One of ten passed: ten times as many, and a quarter more.
        assert_eq!(next(100, 10, 100), 1_250);
        // Nearly all did, or none.
        assert_eq!(next(100, 99, 100), 200);
        assert_eq!(next(100, 0, 100), 1_600);
        assert_eq!(next(100, 1, 100), 1_600);
        assert_eq!(next(usize::MAX, 1, 2), usize::MAX);
    }
}
