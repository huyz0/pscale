//! Rows that a query reads in several places and computes once: a `WITH` query. They are computed
//! as far as the reader that is furthest has read, and kept until the last has read them; with one
//! reader they are not kept.

use std::sync::Arc;

use super::basic::{reset, set};
use super::query::Lazy;
use super::recursion::{Loop, Work};
use super::{BoxedOp, Context, Operator, build_shared, check};
use crate::batch::{Batch, Column};
use crate::error::{ExecError, Result, SqlState};
use crate::expr::Expr;
use crate::memory::{MemoryBudget, Reservation};
use crate::plan::{InitValue, PhysicalPlan, Query};
use crate::types::Schema;

/// One reader of such rows.
pub(super) struct CommonScan {
    index: usize,
    /// The next batch.
    at: usize,
    schema: Arc<Schema>,
}

impl CommonScan {
    pub(super) fn new(index: usize, schema: Arc<Schema>) -> CommonScan {
        CommonScan {
            index,
            at: 0,
            schema,
        }
    }
}

impl Operator for CommonScan {
    fn schema(&self) -> &Arc<Schema> {
        &self.schema
    }

    fn next(&mut self, cx: &Context<'_>, out: &mut Batch) -> Result<bool> {
        cx.check()?;
        let more = cx.env.init.rows(self.index, self.at, out)?;
        self.at += usize::from(more);
        Ok(more)
    }

    fn rest(&mut self) {}

    fn again(&mut self) -> bool {
        self.at = 0;
        true
    }
}

/// Whether `plan` reads one of the init values `of`.
pub(super) fn reads(plan: &PhysicalPlan, of: &[usize]) -> bool {
    let own = matches!(plan, PhysicalPlan::Common { index, .. } | PhysicalPlan::Lateral { index, .. } if of.contains(index));
    own || plan.exprs().into_iter().any(|e| reads_init(e, of))
        || plan.children().into_iter().any(|p| reads(p, of))
}

/// Whether `e` reads one of the init values `of`.
pub(super) fn reads_init(e: &Expr, of: &[usize]) -> bool {
    let mut found = false;
    e.visit(&mut |x| found |= matches!(x, Expr::InitRef { index, .. } | Expr::Subplan { index, .. } if of.contains(index)));
    found
}

/// How many readers each init value has that is rows; [`usize::MAX`] if a step of a recursion
/// or a subquery that runs for each row reads it, each time anew. What a step reads has one reader,
/// unless it is such a subquery within the step. Nothing if there is no such value.
pub(super) fn readers(q: &Query) -> Vec<usize> {
    let is_rows = |v: &InitValue| {
        let own = matches!(v, InitValue::Rows(_));
        own || matches!(v, InitValue::Work(_) | InitValue::Recursion(_))
    };
    if !q.init.iter().any(is_rows) {
        return Vec::new();
    }
    let mut n = vec![0; q.init.len()];
    count(&q.root, 1, &mut n);
    let steps = q.init.iter().enumerate().filter_map(|(i, v)| match v {
        InitValue::Recursion(r) => Some(r.work..i),
        InitValue::Subplan(s) => Some(s.first..i + 1),
        _ => None,
    });
    let steps: Vec<_> = steps.collect();
    for (i, v) in q.init.iter().enumerate() {
        let again = steps.iter().any(|s| s.contains(&i));
        let each = if again { usize::MAX } else { 1 };
        if let InitValue::Recursion(r) = v {
            count(&r.start, each, &mut n);
            count(&r.step, usize::MAX, &mut n);
        } else {
            v.plans().for_each(|p| count(p, each, &mut n));
        }
    }
    let subqueries = q.init.iter().enumerate().filter_map(|(i, v)| match v {
        InitValue::Subplan(s) => Some(s.first..=i),
        _ => None,
    });
    let subqueries: Vec<_> = subqueries.collect();
    let works = q.init.iter().enumerate();
    for (w, _) in works.filter(|(_, v)| matches!(v, InitValue::Work(_))) {
        let within = subqueries.iter().filter(|s| *s.start() > w).cloned();
        let mut plans = within.flatten().flat_map(|i| q.init[i].plans());
        n[w] = if plans.any(|p| reads(p, &[w])) {
            usize::MAX
        } else {
            1
        };
    }
    n
}

fn count(plan: &PhysicalPlan, each: usize, n: &mut [usize]) {
    if let PhysicalPlan::Common { index, .. } = plan {
        n[*index] = n[*index].saturating_add(each);
    }
    plan.children().into_iter().for_each(|p| count(p, each, n));
}

/// Where the next batch comes from.
enum From {
    /// Nobody has read a row yet.
    New,
    Op(BoxedOp),
    Loop(Box<Loop>),
    Work(Work),
    /// It is being computed, or was and failed.
    Failed(Option<ExecError>),
    End,
}

/// What a kept column takes besides its values: itself, and what small allocations are rounded up by.
const COLUMN_BYTES: usize = size_of::<Column>() + 32;

struct Kept {
    batch: Batch,
    /// How many are still to read it.
    readers: usize,
    bytes: usize,
}

/// The rows of one init value.
pub(super) struct Rows {
    from: From,
    readers: usize,
    kept: Vec<Kept>,
    held: Reservation,
}

impl Rows {
    pub(super) fn new(readers: usize, budget: &MemoryBudget) -> Rows {
        Rows {
            from: From::New,
            readers,
            kept: Vec::new(),
            held: budget.reservation(),
        }
    }

    /// Back to none computed.
    pub(super) fn forget(&mut self) {
        self.from = From::New;
        self.kept.clear();
        self.held = self.held.none();
    }

    /// Lets go of what others may need until the next batch is asked for.
    pub(super) fn rest(&mut self) {
        match &mut self.from {
            From::Op(op) => op.rest(),
            From::Loop(l) => l.rest(),
            _ => {}
        }
    }

    /// Puts what the step before added in the place of what the step read, and the other way round.
    pub(super) fn work(&mut self, added: &mut Work) {
        match &mut self.from {
            From::Work(old) => std::mem::swap(old, added),
            other => *other = From::Work(std::mem::take(added)),
        }
    }

    /// Makes `rows` what its one reader reads next.
    pub(super) fn put(&mut self, rows: Batch) {
        self.from = From::Work(Work::of(rows));
    }

    /// Adds `b` to the rows that its readers read, which end with it until more are added.
    pub(super) fn add(&mut self, b: &Batch) -> Result<()> {
        self.from = From::End;
        match b.rows() {
            0 => Ok(()),
            _ => self.keep(b),
        }
    }

    /// Kept batch `at`, for one of its readers.
    fn give(&mut self, at: usize, out: &mut Batch) -> Result<()> {
        let k = &mut self.kept[at];
        if k.readers < usize::MAX {
            k.readers -= 1;
        }
        if k.readers > 0 {
            return copy(&k.batch, out);
        }
        *out = std::mem::replace(&mut k.batch, Batch::empty());
        self.held.resize(self.held.bytes() - k.bytes)
    }

    /// Keeps a copy of `b`, which one has read, for the others.
    fn keep(&mut self, b: &Batch) -> Result<()> {
        // A batch may have few rows, and its columns then take more than their values.
        let bytes = bytes_of(b) + size_of::<Kept>() + b.columns.len() * COLUMN_BYTES;
        self.held.grow(bytes)?;
        self.kept.push(Kept {
            batch: b.compact(),
            readers: match self.readers {
                usize::MAX => usize::MAX,
                n => n - 1,
            },
            bytes,
        });
        Ok(())
    }
}

/// What the live rows of `b` take once they are copied.
pub(super) fn bytes_of(b: &Batch) -> usize {
    let column = |c: &Column| match &b.sel {
        Some(s) => c.gather_bytes(s),
        None => c.heap_bytes(),
    };
    b.columns.iter().map(column).sum()
}

/// The live rows of `from` in the buffers of `to`.
pub(super) fn copy(from: &Batch, to: &mut Batch) -> Result<()> {
    to.columns.truncate(from.columns.len());
    for (k, c) in from.columns.iter().enumerate() {
        match to.columns.get_mut(k).filter(|t| t.ty == c.ty) {
            Some(t) => {
                reset(t);
                t.charge = None;
                t.extend_from(c, from.live())?;
            }
            None => {
                let mut c = match &from.sel {
                    Some(s) => c.gather(s),
                    None => c.clone(),
                };
                c.charge = None;
                set(to, k, c);
            }
        }
    }
    (to.len, to.sel) = (from.rows(), None);
    Ok(())
}

impl Lazy<'_> {
    /// [`LazyValues::rows`](crate::scalar::eval::LazyValues::rows).
    pub(super) fn read_rows(&self, index: usize, at: usize, out: &mut Batch) -> Result<bool> {
        let cell = &self.kept.rows[index];
        // What computes them reads others of the query's init values, never these.
        let (mut from, keep) = {
            let rows = &mut *cell.borrow_mut();
            if at < rows.kept.len() {
                rows.give(at, out)?;
                return Ok(true);
            }
            match &mut rows.from {
                From::Work(w) if rows.readers > 1 => return w.show(at, out),
                From::Work(w) => return Ok(w.give(out)),
                From::End => return Ok(false),
                From::Failed(e) => return Err(e.clone().unwrap_or_else(itself)),
                _ => {}
            }
            let from = std::mem::replace(&mut rows.from, From::Failed(None));
            (from, rows.readers > 1)
        };
        let made = loop {
            match self.make(index, &mut from, out) {
                // Readers count the batches that are kept.
                Ok(true) if keep && out.rows() == 0 => {}
                made => break made,
            }
        };
        let rows = &mut *cell.borrow_mut();
        let made = match made {
            Ok(true) if keep => rows.keep(out).map(|()| true),
            made => made,
        };
        rows.from = match &made {
            Ok(true) => from,
            Ok(false) => From::End,
            Err(e) => From::Failed(Some(e.clone())),
        };
        made
    }

    /// The next batch of `from`.
    fn make(&self, index: usize, from: &mut From, out: &mut Batch) -> Result<bool> {
        if let From::New = from {
            *from = match &self.init[index] {
                InitValue::Rows(p) => From::Op(build_shared(
                    p,
                    &check(p)?,
                    self.budget,
                    (self.shared, self.eyes()),
                )?),
                InitValue::Recursion(r) => From::Loop(Box::new(Loop::new(self, index, r)?)),
                _ => return Err(itself()),
            };
        }
        match from {
            From::Op(op) => op.next(&self.context(), out),
            From::Loop(l) => l.next(self, out),
            _ => Err(itself()),
        }
    }
}

fn itself() -> ExecError {
    let what = "rows that are read while they are computed";
    ExecError::new(SqlState::InternalError, what)
}
