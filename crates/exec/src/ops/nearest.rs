//! `ORDER BY` a distance under a `LIMIT`, by an index: the same sort, of rows that the index says are
//! near instead of all. The rows, the conditions on them and their distances are the table's, so all
//! that the index decides is which rows are looked at. Where other indexes find the rows that meet the
//! conditions, and these are few, they are all looked at.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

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

type Cursor = Box<dyn RowCursor + Send>;

/// How much larger each round may be than the one before.
const LEAP: usize = 16;

/// So many rows that the conditions allow are looked up and sorted. That takes about as long as a
/// search and the lookups of what it finds, and is exact.
const FEW: usize = 1_024;

/// [`PhysicalPlan::Nearest`].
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
    given: VecDeque<Batch>,
    held: Reservation,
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
            given: VecDeque::new(),
            held: budget.reservation(),
        }
    }

    fn sort(&self, of: &Again, shared: Option<&Arc<Shared>>) -> Result<BoxedOp> {
        let mut op = build_shared(&of.plan, &of.node, &self.budget, (shared, None))?;
        op.bound(self.rows);
        Ok(op)
    }

    /// The next rows of `op`, kept to be given later; none at its end.
    fn keep(&mut self, op: &mut BoxedOp, cx: &Context<'_>) -> Result<Option<usize>> {
        let mut b = Batch::empty();
        if !op.next(cx, &mut b)? {
            return Ok(None);
        }
        let bytes: usize = b.columns.iter().map(Column::heap_bytes).sum();
        self.held.grow(bytes)?;
        let rows = b.rows();
        self.given.push_back(b);
        Ok(Some(rows))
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
        self.keep(&mut op, &cx)?;
        if first.had_more.load(Ordering::Relaxed) {
            self.given.clear();
            self.held.resize(0)?;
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
            let few = Few {
                of: cx.source,
                rows: RefCell::new(Some(found)),
            };
            let cx = Context {
                source: &few,
                ..*cx
            };
            let mut op = self.sort(&sort, None)?;
            let mut count = 0;
            while count < wanted
                && let Some(rows) = self.keep(&mut op, &cx)?
            {
                count += rows;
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
    rows: RefCell<Option<Cursor>>,
}

impl TableSource for Few<'_> {
    fn scan(&self, _: &TableRef) -> Result<Cursor> {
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
    ) -> Result<Cursor> {
        self.of.range(table, index, lo, hi)
    }
}

/// Tables whose cursors give the first [`FEW`] rows that an index finds.
struct First<'a> {
    of: &'a dyn TableSource,
    /// Whether one of them had more.
    had_more: Arc<AtomicBool>,
}

impl<'a> First<'a> {
    fn new(of: &'a dyn TableSource) -> Self {
        let had_more = Arc::default();
        First { of, had_more }
    }

    fn some(&self, mut rows: Cursor) -> Result<Cursor> {
        rows.expect(FEW + 1);
        // Then none of them is of use.
        let left = match rows.has_more(FEW)? {
            true => 0,
            false => FEW,
        };
        Ok(Box::new(FirstRows {
            rows,
            left,
            had_more: Arc::clone(&self.had_more),
        }))
    }
}

impl TableSource for First<'_> {
    fn scan(&self, table: &TableRef) -> Result<Cursor> {
        self.some(self.of.scan(table)?)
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
    ) -> Result<Cursor> {
        self.some(self.of.range(table, index, lo, hi)?)
    }

    fn probe(&self, table: &TableRef, index: &IndexRef, keys: &[Vec<Datum>]) -> Result<Cursor> {
        self.some(self.of.probe(table, index, keys)?)
    }
}

/// The first rows of a cursor. It is not asked whether the table is better scanned, as they are few, nor
/// whether an index has all of them: no ordered index has vectors.
struct FirstRows {
    rows: Cursor,
    left: usize,
    had_more: Arc<AtomicBool>,
}

impl RowCursor for FirstRows {
    fn next_row(&mut self) -> Result<Option<&[u8]>> {
        let row = self.rows.next_row()?;
        let Some(left) = self.left.checked_sub(1) else {
            self.had_more.fetch_or(row.is_some(), Ordering::Relaxed);
            return Ok(None);
        };
        self.left = left;
        Ok(row)
    }

    fn rest(&mut self) {
        self.rows.rest();
    }

    fn turn(&mut self) -> Result<()> {
        self.rows.turn()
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
