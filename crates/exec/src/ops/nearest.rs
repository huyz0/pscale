//! `ORDER BY` a distance under a `LIMIT`, by an index: the same sort, of rows that the index says are
//! near instead of all. The rows, the conditions on them and their distances are the table's, so all
//! that the index decides is which rows are looked at.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::Arc;

use super::crew::Shared;
use super::source::{KeyEnd, RowCursor, TableSource};
use super::{Again, BoxedOp, Context, Operator, build_shared};
use crate::batch::{Batch, Column};
use crate::error::{ExecError, Result};
use crate::expr::Expr;
use crate::memory::{MemoryBudget, Reservation};
use crate::plan::{IndexRef, NearRef, PhysicalPlan, TableRef};
use crate::scalar::eval::eval_row;
use crate::types::{Datum, Schema};

/// How much larger each round may be than the one before.
const LEAP: usize = 16;

/// [`PhysicalPlan::Nearest`].
pub struct Nearest {
    sort: Arc<Again>,
    index: NearRef,
    query: Expr,
    budget: MemoryBudget,
    shared: Option<Arc<Shared>>,
    /// How many rows will be asked for.
    rows: u64,
    /// The sort that gives them, once begun, and what it gave already.
    op: Option<BoxedOp>,
    given: VecDeque<Batch>,
    held: Reservation,
}

impl Nearest {
    pub(crate) fn new(
        sort: Arc<Again>,
        (index, query): (NearRef, Expr),
        budget: &MemoryBudget,
        shared: Option<&Arc<Shared>>,
    ) -> Nearest {
        Nearest {
            sort,
            index,
            query,
            budget: budget.clone(),
            shared: shared.cloned(),
            rows: u64::MAX,
            op: None,
            given: VecDeque::new(),
            held: budget.reservation(),
        }
    }

    fn sort(&self, shared: Option<&Arc<Shared>>) -> Result<BoxedOp> {
        let mut op = build_shared(&self.sort.plan, &self.sort.node, &self.budget, shared)?;
        op.bound(self.rows);
        Ok(op)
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
        let table = table(&self.sort.plan);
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
            let few = Few {
                of: cx.source,
                rows: RefCell::new(Some(found)),
            };
            let cx = Context {
                source: &few,
                ..*cx
            };
            let mut op = self.sort(None)?;
            let mut count = 0;
            let mut more = true;
            while more && count < wanted {
                let mut b = Batch::empty();
                more = op.next(&cx, &mut b)?;
                if more {
                    count += b.rows();
                    let bytes: usize = b.columns.iter().map(Column::heap_bytes).sum();
                    self.held.grow(bytes)?;
                    self.given.push_back(b);
                }
            }
            if count >= wanted {
                return Ok(Some(op));
            }
            self.given.clear();
            self.held.resize(0)?;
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

/// The table that the sort is of.
fn table(plan: &PhysicalPlan) -> Option<&TableRef> {
    match plan {
        PhysicalPlan::SeqScan { table, .. } => Some(table),
        _ => plan.children().first().and_then(|p| table(p)),
    }
}

impl Operator for Nearest {
    fn schema(&self) -> &Arc<Schema> {
        &self.sort.node.schema
    }

    fn next(&mut self, cx: &Context<'_>, out: &mut Batch) -> Result<bool> {
        if self.op.is_none() {
            let near = self.near(cx)?;
            self.op = Some(match near {
                Some(op) => op,
                None => self.sort(self.shared.as_ref())?,
            });
        }
        if let Some(b) = self.given.pop_front() {
            *out = b;
            if self.given.is_empty() {
                self.held.resize(0)?;
            }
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

/// Tables of which the one that is scanned has a few rows only.
struct Few<'a> {
    of: &'a dyn TableSource,
    rows: RefCell<Option<Box<dyn RowCursor + Send>>>,
}

impl TableSource for Few<'_> {
    fn scan(&self, _: &TableRef) -> Result<Box<dyn RowCursor + Send>> {
        let rows = self.rows.borrow_mut().take();
        rows.ok_or_else(|| ExecError::unsupported("a second scan of near rows"))
    }

    fn get(&self, table: &TableRef, key: &[Datum], row: &mut Vec<u8>) -> Result<bool> {
        self.of.get(table, key, row)
    }

    fn range(
        &self,
        table: &TableRef,
        index: &IndexRef,
        lo: Option<KeyEnd<'_>>,
        hi: Option<KeyEnd<'_>>,
    ) -> Result<Box<dyn RowCursor + Send>> {
        self.of.range(table, index, lo, hi)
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
