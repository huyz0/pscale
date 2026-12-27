//! `ORDER BY` a distance under a `LIMIT`, by an index: the same sort, of rows that the index says are
//! near instead of all. The rows, the conditions on them and their distances are the table's, so all
//! that the index decides is which rows are looked at. Where other indexes find the rows that meet the
//! conditions, and these are few, they are all looked at.

use std::sync::Arc;

use super::crew::Shared;
use super::few::{Few, First, Kept, table};
use super::{Again, BoxedOp, Context, Eyes, Operator, build_shared};
use crate::batch::Batch;
use crate::error::Result;
use crate::expr::Expr;
use crate::memory::MemoryBudget;
use crate::plan::{Beside, NearRef};
use crate::scalar::eval::eval_row;
use crate::types::{Datum, Schema};

/// How much larger each round may be than the one before.
const LEAP: usize = 16;

/// Plans made anew for each try: the sort of all rows, by another path, and the rows that the index has
/// none of with what the conditions want the key below.
type Plans = (
    Arc<Again>,
    Option<Arc<Again>>,
    Option<(Arc<Again>, Option<Expr>)>,
);

/// [`crate::plan::PhysicalPlan::Nearest`].
pub struct Nearest {
    /// The sort of all rows, and by another path.
    sort: Arc<Again>,
    path: Option<Arc<Again>>,
    /// The rows that the index has none of, and below what the conditions want the key.
    others: Option<(Arc<Again>, Option<Expr>)>,
    index: NearRef,
    query: Expr,
    beside: Vec<Beside>,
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
        (sort, path, others): Plans,
        (index, query, beside): (NearRef, Expr, Vec<Beside>),
        budget: &MemoryBudget,
        shared: Option<&Arc<Shared>>,
    ) -> Nearest {
        Nearest {
            sort,
            path,
            others,
            index,
            query,
            beside,
            budget: budget.clone(),
            shared: shared.cloned(),
            rows: u64::MAX,
            op: None,
            given: Kept::new(budget),
        }
    }

    fn sort(&self, of: &Again, shared: Option<&Arc<Shared>>) -> Result<BoxedOp> {
        let mut op = build_shared(&of.plan, &of.node, &self.budget, (shared, Eyes::default()))?;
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
        // One whose value cannot be made is left to whoever tests a row by it.
        let beside = self.beside.iter().filter_map(|b| b.known(&cx.env).ok());
        let beside: Vec<_> = beside.collect();
        let mut look = wanted;
        loop {
            cx.check()?;
            let found = cx
                .source
                .nearest(table, &self.index, (&query, &beside), look)?;
            let Some(found) = found else {
                return Ok(None);
            };
            let few = Few::new(cx.source, found.rows);
            let all = found.all;
            let some = Context {
                source: &few,
                ..*cx
            };
            let mut op = self.sort(&sort, None)?;
            let mut count = 0;
            while count < wanted
                && let Some(rows) = self.given.keep(&mut op, &some)?
            {
                count += rows;
            }
            if count >= wanted {
                return Ok(Some(op));
            }
            if all {
                return self.others((wanted - count) as u64, cx, op).map(Some);
            }
            self.given.clear()?;
            look = next(look, count, wanted);
        }
    }
}

impl Nearest {
    /// So many of the rows that the index has none of. `op`, which has ended, if there are none.
    fn others(&self, rows: u64, cx: &Context<'_>, op: BoxedOp) -> Result<BoxedOp> {
        let Some((others, below)) = &self.others else {
            return Ok(op);
        };
        if let Some(below) = below {
            // Null: then the conditions let nothing pass.
            let below = eval_row(below, &[], &cx.env)?;
            let wanted = matches!(below, Datum::Float8(b) if b > 0.0 || b.is_nan());
            if !wanted {
                return Ok(op);
            }
        }
        let shared = self.shared.as_ref();
        let mut op = build_shared(
            &others.plan,
            &others.node,
            &self.budget,
            (shared, Eyes::default()),
        )?;
        op.bound(rows);
        // Few of a table's rows have a rare word: then the first that are read are such.
        op.expect(usize::try_from(rows).unwrap_or(usize::MAX));
        Ok(op)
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
