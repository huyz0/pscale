//! A plan over some of its table's rows: those that another index finds, or as many as are few.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::crew::Shared;
use super::matching::Matching;
use super::nearest::Nearest;
use super::source::{KeyEnd, RowCursor, TableSource};
use super::{BoxedOp, Context, Node, Watch};
use crate::batch::{Batch, Column};
use crate::error::{ExecError, Result};
use crate::memory::{MemoryBudget, Reservation};
use crate::plan::{IndexRef, PhysicalPlan, TableRef};
use crate::types::Datum;

type Cursor = Box<dyn RowCursor + Send>;

/// So many rows that the conditions allow are looked up and read. That takes about as long as a
/// search and the lookups of what it finds, and is exact.
pub(super) const FEW: usize = 1_024;

/// Batches to be given later.
pub(super) struct Kept {
    batches: VecDeque<Batch>,
    held: Reservation,
}

impl Kept {
    pub(super) fn new(budget: &MemoryBudget) -> Self {
        Kept {
            batches: VecDeque::new(),
            held: budget.reservation(),
        }
    }

    /// Keeps the next batch of `op`, and says how many rows that has; none at its end.
    pub(super) fn keep(&mut self, op: &mut BoxedOp, cx: &Context<'_>) -> Result<Option<usize>> {
        let mut b = Batch::empty();
        if !op.next(cx, &mut b)? {
            return Ok(None);
        }
        let bytes: usize = b.columns.iter().map(Column::heap_bytes).sum();
        self.held.grow(bytes)?;
        let rows = b.rows();
        self.batches.push_back(b);
        Ok(Some(rows))
    }

    pub(super) fn clear(&mut self) -> Result<()> {
        self.batches.clear();
        self.held.resize(0)
    }

    /// The next batch as `out`, if there is one.
    pub(super) fn give(&mut self, out: &mut Batch) -> Result<bool> {
        let Some(b) = self.batches.pop_front() else {
            return Ok(false);
        };
        *out = b;
        if self.batches.is_empty() {
            self.held.resize(0)?;
        }
        Ok(true)
    }
}

/// The operator of a node over the rows that search indexes find, whose inputs are built again for each
/// try.
pub(super) fn build(
    plan: &PhysicalPlan,
    node: &Node,
    budget: &MemoryBudget,
    (shared, watch): (Option<&Arc<Shared>>, Option<&Watch>),
) -> BoxedOp {
    if let Some(watch) = watch {
        let again = plan.children().into_iter().zip(&node.again);
        again.for_each(|(plan, of)| watch.copied(plan, &of.plan));
    }
    match plan {
        PhysicalPlan::Nearest {
            index,
            query,
            beside,
            below,
            path,
            ..
        } => {
            let mut of = node.again.iter().cloned();
            let sort = of.next().expect("checked above");
            let path = path.as_ref().and_then(|_| of.next());
            let rest = of.next().map(|rest| (rest, below.clone()));
            let of = (index.clone(), query.clone(), beside.clone());
            Box::new(Nearest::new((sort, path, rest), of, budget, shared))
        }
        PhysicalPlan::Matching {
            any, bounded, path, ..
        } => {
            let mut of = node.again.iter().cloned();
            let all = of.next().expect("checked above");
            let path = path.as_ref().and_then(|_| of.next());
            Box::new(Matching::new(
                (all, path, of.next()),
                *bounded,
                any.clone(),
                budget,
                (shared, watch),
            ))
        }
        _ => unreachable!("over the rows of a search index"),
    }
}

/// The table that `plan` reads first.
pub(super) fn table(plan: &PhysicalPlan) -> Option<&TableRef> {
    match plan {
        PhysicalPlan::SeqScan { table, .. } => Some(table),
        _ => plan.children().first().and_then(|p| table(p)),
    }
}

/// Tables of which the one that is scanned has a few rows only.
pub(super) struct Few<'a> {
    of: &'a dyn TableSource,
    rows: RefCell<Option<Cursor>>,
}

impl<'a> Few<'a> {
    pub(super) fn new(of: &'a dyn TableSource, rows: Cursor) -> Self {
        let rows = RefCell::new(Some(rows));
        Few { of, rows }
    }
}

impl TableSource for Few<'_> {
    fn scan(&self, _: &TableRef) -> Result<Cursor> {
        let rows = self.rows.borrow_mut().take();
        rows.ok_or_else(|| ExecError::unsupported("a second scan of some rows"))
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
pub(super) struct First<'a> {
    of: &'a dyn TableSource,
    /// Whether one of them had more.
    had_more: Arc<AtomicBool>,
}

impl<'a> First<'a> {
    pub(super) fn new(of: &'a dyn TableSource) -> Self {
        let had_more = Arc::default();
        First { of, had_more }
    }

    pub(super) fn had_more(&self) -> bool {
        self.had_more.load(Ordering::Relaxed)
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
    fn part(
        &self,
        table: &TableRef,
        held: &dyn Fn(&[usize]) -> Option<Vec<Datum>>,
        indexes: &mut [&mut IndexRef],
    ) -> Result<Option<TableRef>> {
        self.of.part(table, held, indexes)
    }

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
