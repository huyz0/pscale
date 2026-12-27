//! The rows of operators that others may help with, in the order one thread
//! would give them: each part's batches are kept until those of the parts
//! before it have been handed out.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::{Job, Shared, Task, Turn, Watch, begin};
use crate::batch::{Batch, Column};
use crate::error::Result;
use crate::expr::Expr;
use crate::memory::{MemoryBudget, Reservation};
use crate::ops::{BoxedOp, Context, Lacked, Operator, Wanted};
use crate::plan::SortKey;
use crate::types::Schema;

/// The most bytes of batches kept ahead of the reader.
const AHEAD: usize = 8 << 20;
/// Emptied batches kept to be filled again.
const SPARE: usize = 32;

#[derive(Default)]
struct Output {
    batches: VecDeque<Batch>,
    ended: bool,
}

struct Kept {
    /// The part being handed out.
    at: u32,
    parts: BTreeMap<u32, Output>,
    /// What the batches kept hold.
    bytes: usize,
    held: Reservation,
    /// Whether the budget has no room for them.
    full: bool,
    spare: Vec<Batch>,
}

/// Batches on their way to the query's thread.
pub(super) struct Queue {
    kept: Mutex<Kept>,
    ahead: usize,
}

fn bytes(b: &Batch) -> usize {
    b.columns.iter().map(Column::heap_bytes).sum()
}

impl Queue {
    fn new(budget: &MemoryBudget) -> Queue {
        Queue {
            kept: Mutex::new(Kept {
                at: 0,
                parts: BTreeMap::new(),
                bytes: 0,
                held: budget.reservation(),
                full: false,
                spare: Vec::new(),
            }),
            ahead: AHEAD.min(budget.limit().saturating_sub(budget.used()) / 8),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The next batch in order, put in `out`, or the part to wait for.
    fn pop(&self, out: &mut Batch) -> std::result::Result<(), u32> {
        let mut k = self.lock();
        loop {
            let at = k.at;
            let Some(part) = k.parts.get_mut(&at) else {
                return Err(at);
            };
            if let Some(b) = part.batches.pop_front() {
                k.bytes -= bytes(&b);
                k.settle();
                let old = std::mem::replace(out, b);
                k.keep(old);
                return Ok(());
            }
            if !part.ended {
                return Err(at);
            }
            k.parts.remove(&at);
            k.at += 1;
        }
    }
}

impl Kept {
    fn settle(&mut self) {
        self.full = self.held.resize(self.bytes).is_err();
    }

    /// Keeps the buffers of a batch handed out before, unless they are
    /// charged to the query or unusually large.
    fn keep(&mut self, b: Batch) {
        let large = bytes(&b) > AHEAD / SPARE;
        let charged = b.columns.iter().any(|c| c.charge.is_some());
        if self.spare.len() < SPARE && !b.columns.is_empty() && !large && !charged {
            self.spare.push(b);
        }
    }
}

impl Task for Queue {
    type Own = ();

    fn own(&self) -> Result<()> {
        Ok(())
    }

    fn take(&self, _: &mut (), part: u32, batch: &mut Batch, _: &Context<'_>) -> Result<()> {
        if batch.rows() == 0 {
            return Ok(());
        }
        let mut k = self.lock();
        let spare = k.spare.pop().unwrap_or_else(Batch::empty);
        let b = std::mem::replace(batch, spare);
        k.bytes += bytes(&b);
        k.settle();
        k.parts.entry(part).or_default().batches.push_back(b);
        Ok(())
    }

    fn end(&self, part: u32) {
        self.lock().parts.entry(part).or_default().ended = true;
    }

    fn room(&self, begin: bool) -> bool {
        let k = self.lock();
        let most = if begin { self.ahead / 2 } else { self.ahead };
        k.bytes == 0 || (!k.full && k.bytes < most)
    }

    fn ready(&self) -> bool {
        let k = self.lock();
        let next = k.parts.get(&k.at);
        next.is_some_and(|p| p.ended || !p.batches.is_empty())
    }
}

/// See the module documentation.
pub struct Gather {
    op: BoxedOp,
    schema: Arc<Schema>,
    shared: Arc<Shared>,
    watch: Watch,
    job: Option<Arc<Job<Queue>>>,
    done: bool,
}

impl Gather {
    /// `op`, which does nothing but pass on a scan's rows.
    pub(crate) fn new(op: BoxedOp, shared: &Arc<Shared>) -> Gather {
        Gather {
            schema: Arc::clone(op.schema()),
            op,
            shared: Arc::clone(shared),
            watch: Watch::default(),
            job: None,
            done: false,
        }
    }
}

impl Operator for Gather {
    fn schema(&self) -> &Arc<Schema> {
        &self.schema
    }

    fn rest(&mut self) {
        match &self.job {
            Some(job) => job.rest(),
            None => self.op.rest(),
        }
    }

    fn next(&mut self, cx: &Context<'_>, out: &mut Batch) -> Result<bool> {
        let Some(job) = &self.job else {
            let more = self.op.next(cx, out)?;
            if more && self.watch.begins(&self.shared.helpers) {
                let queue = |_: &_| Some(Queue::new(&self.shared.settings.budget));
                self.job = begin(&mut self.op, || (), queue, &self.shared, cx)?;
            }
            return Ok(more);
        };
        if self.done {
            return Ok(false);
        }
        cx.check()?;
        let queue = &job.task;
        loop {
            let at = match queue.pop(out) {
                Ok(()) => {
                    job.call(&mut self.watch);
                    return Ok(true);
                }
                Err(at) => at,
            };
            // With much kept already, only what comes next is worked on.
            let upto = if queue.room(false) { u32::MAX } else { at };
            match job.turn(cx, upto)? {
                Turn::Worked => job.call(&mut self.watch),
                Turn::Wait => job.wait(upto),
                Turn::Over if queue.ready() => {}
                Turn::Over => {
                    self.done = true;
                    job.finish()?;
                    return Ok(false);
                }
            }
        }
    }

    fn expect(&mut self, rows: usize) {
        self.op.expect(rows);
    }

    fn fields(&mut self, column: usize, names: Vec<Expr>) {
        self.op.fields(column, names);
    }

    fn finds(&self, columns: &[Option<usize>]) -> bool {
        self.job.is_none() && self.op.finds(columns)
    }

    fn only(&mut self, keys: &Wanted) -> Result<()> {
        self.op.only(keys)
    }

    fn lacks(&mut self, columns: &[Option<usize>], keys: &Arc<Lacked>) {
        self.op.lacks(columns, keys);
    }

    fn first(&mut self, keys: &[SortKey], rows: u64) {
        self.op.first(keys, rows);
    }
}

impl Drop for Gather {
    fn drop(&mut self) {
        if let Some(job) = &self.job {
            job.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scalar::eval::Env;
    use crate::testgen::source::MemSource;
    use crate::types::{Datum, SqlType};

    fn numbers(n: i64) -> Batch {
        let all: Vec<Datum> = (0..n).map(Datum::Int8).collect();
        let c = Column::from_datums(SqlType::INT8, &all).unwrap();
        Batch::new(vec![c], n as usize)
    }

    fn put(q: &Queue, part: u32, rows: i64) {
        let source = MemSource::new();
        let cx = Context {
            env: Env::default(),
            source: &source,
            interrupt: None,
        };
        q.take(&mut (), part, &mut numbers(rows), &cx).unwrap();
    }

    #[test]
    fn batches_come_in_the_order_of_parts() {
        let budget = MemoryBudget::new(1 << 30);
        let q = Queue::new(&budget);
        let mut out = Batch::empty();
        put(&q, 1, 10);
        q.end(1);
        assert!(!q.ready());
        assert_eq!(q.pop(&mut out), Err(0));
        put(&q, 0, 20);
        put(&q, 0, 0);
        put(&q, 0, 30);
        assert!(q.ready());
        for rows in [20, 30] {
            assert_eq!(q.pop(&mut out), Ok(()));
            assert_eq!(out.rows(), rows);
        }
        assert_eq!(q.pop(&mut out), Err(0));
        assert!(!q.ready());
        q.end(0);
        assert!(q.ready());
        assert_eq!((q.pop(&mut out), out.rows()), (Ok(()), 10));
        assert_eq!(q.pop(&mut out), Err(2));
    }

    #[test]
    fn what_is_kept_ahead_has_a_bound_and_is_charged() {
        assert_eq!(AHEAD, 8 << 20);
        let rows = 1 << 15;
        let one = bytes(&numbers(rows));
        assert!(one >= 8 << 15);
        for (limit, ahead) in [(1 << 30, AHEAD), (32 << 20, 4 << 20)] {
            let budget = MemoryBudget::new(limit);
            let q = Queue::new(&budget);
            let mut n = 0;
            while q.room(false) {
                assert_eq!(q.room(true), n == 0 || n * one < ahead / 2);
                assert_eq!(budget.used(), n * one);
                put(&q, n as u32 % 3, rows);
                n += 1;
            }
            assert_eq!(n, ahead.div_ceil(one));
            let mut out = Batch::empty();
            for left in (0..n).rev() {
                while q.pop(&mut out).is_err() {
                    let at = q.lock().at;
                    q.end(at);
                }
                assert_eq!(budget.used(), left * one);
            }
        }
        // With no room for one batch, one is kept all the same.
        let budget = MemoryBudget::new(one / 2);
        let q = Queue::new(&budget);
        assert!(q.room(true));
        put(&q, 0, rows);
        assert!(!q.room(true) && !q.room(false));
    }

    #[test]
    fn a_batch_handed_out_is_filled_again() {
        let budget = MemoryBudget::new(1 << 30);
        let q = Queue::new(&budget);
        let spares = || q.lock().spare.len();
        for _ in 0..3 {
            put(&q, 0, 100);
            put(&q, 0, (AHEAD / SPARE) as i64);
        }
        let mut out = Batch::empty();
        for want in [0, 1, 1, 2, 2, 3] {
            // The one before goes back, unless it was large.
            q.pop(&mut out).unwrap();
            assert_eq!(spares(), want);
        }
        put(&q, 0, 1);
        assert_eq!(spares(), 2);
        (0..2 * SPARE).for_each(|_| q.lock().keep(numbers(1)));
        assert_eq!(spares(), SPARE);
    }
}
