//! `WITH RECURSIVE`: Postgres's `RecursiveUnion`. The step's operators are kept from step to step,
//! with the hash tables of what is the same in each.

use std::sync::Arc;

use super::agg::Seen;
use super::common::{bytes_of, copy, reads, reads_init};
use super::query::Lazy;
use super::{BoxedOp, Building, Node, build_shared, check};
use crate::batch::{BATCH_ROWS, Batch};
use crate::error::{ExecError, Result};
use crate::memory::Reservation;
use crate::plan::{InitValue, Recursion};

/// Rows that a step added, for the next to read. The buffers go from step to step.
#[derive(Default)]
pub(super) struct Work {
    /// The rows, and after them buffers without any.
    batches: Vec<Batch>,
    filled: usize,
    /// How many of them were read.
    read: usize,
    /// The bytes of the rows, and what is reserved: the most they took.
    bytes: usize,
    held: Option<Reservation>,
}

impl Work {
    /// Those of `batch`, which are few.
    pub(super) fn of(batch: Batch) -> Work {
        Work {
            filled: 1,
            batches: vec![batch],
            ..Work::default()
        }
    }

    /// The next batch, for the only one who reads it; false after the last.
    pub(super) fn give(&mut self, out: &mut Batch) -> bool {
        if self.read == self.filled {
            return false;
        }
        std::mem::swap(out, &mut self.batches[self.read]);
        self.read += 1;
        true
    }

    /// Batch `at`, for one of several who read it.
    pub(super) fn show(&self, at: usize, out: &mut Batch) -> Result<bool> {
        match self.batches[..self.filled].get(at) {
            Some(b) => copy(b, out).map(|()| true),
            None => Ok(false),
        }
    }

    /// Adds a copy of the live rows of `b`.
    fn add(&mut self, b: &Batch, held: &Reservation) -> Result<()> {
        let rows = b.rows();
        let (all, held) = (
            &mut self.bytes,
            self.held.get_or_insert_with(|| held.another()),
        );
        let mut grow = |more: usize| {
            *all += more;
            match *all > held.bytes() {
                true => held.grow(*all - held.bytes()),
                false => Ok(()),
            }
        };
        let last = self.batches[..self.filled].last_mut();
        if let Some(last) = last.filter(|l| l.len + rows <= BATCH_ROWS) {
            for (to, c) in last.columns.iter_mut().zip(&b.columns) {
                to.reserve_for(c, b.live(), &mut grow)?;
                to.extend_from(c, b.live())?;
            }
            last.len += rows;
            return Ok(());
        }
        grow(bytes_of(b))?;
        if self.filled == self.batches.len() {
            self.batches.push(Batch::empty());
        }
        copy(b, &mut self.batches[self.filled])?;
        self.filled += 1;
        Ok(())
    }

    /// Without rows, for others.
    fn clear(&mut self) {
        (self.filled, self.read, self.bytes) = (0, 0, 0);
    }
}

/// A recursion being computed: init value `index`.
pub(super) struct Loop {
    index: usize,
    /// The init values that differ from step to step; the first is the rows that it reads.
    step: Vec<usize>,
    /// The step's plan, checked.
    node: Node,
    /// The start's operators, then the step's.
    op: BoxedOp,
    stepping: bool,
    seen: Option<Seen>,
    /// What this step added.
    added: Work,
    held: Reservation,
    batch: Batch,
    /// Whether the rows of `batch` are still to be given.
    waiting: bool,
    /// How many rows were given.
    gave: usize,
    /// An error of a row after those given last.
    pending: Option<ExecError>,
}

impl Loop {
    pub(super) fn new(lazy: &Lazy<'_>, index: usize, r: &Recursion) -> Result<Loop> {
        let mut step = vec![r.work];
        for i in r.work + 1..index {
            let v = &lazy.init[i];
            let of_expr = matches!(v, InitValue::Expr(e) if reads_init(e, &step));
            if of_expr || v.plans().any(|p| reads(p, &step)) {
                step.push(i);
            }
        }
        let start = check(&r.start)?;
        let schema = Arc::clone(&start.schema);
        let seen = r.distinct.then(|| Seen::new(&schema, lazy.budget));
        Ok(Loop {
            index,
            step,
            node: check(&r.step)?,
            op: build_shared(&r.start, &start, lazy.budget, (lazy.shared, lazy.watched()))?,
            stepping: false,
            seen: seen.transpose()?,
            added: Work::default(),
            held: lazy.budget.reservation(),
            batch: Batch::empty(),
            waiting: false,
            gave: 0,
            pending: None,
        })
    }

    pub(super) fn rest(&mut self) {
        self.op.rest();
    }

    /// The next rows: of several steps where each adds few, but never many more than were asked
    /// for so far, so that a reader who stops early has little computed in vain. An error of a
    /// row waits until those before it were read.
    pub(super) fn next(&mut self, lazy: &Lazy<'_>, out: &mut Batch) -> Result<bool> {
        if let Some(e) = self.pending.take() {
            return Err(e);
        }
        if std::mem::take(&mut self.waiting) {
            std::mem::swap(out, &mut self.batch);
            self.gave += out.rows();
            return Ok(true);
        }
        let enough = self.gave.clamp(1, BATCH_ROWS);
        let mut got = 0;
        while got < enough {
            match self.more(lazy) {
                Ok(true) => {}
                Ok(false) => break,
                Err(e) if got == 0 => return Err(e),
                Err(e) => {
                    self.pending = Some(e);
                    break;
                }
            }
            let n = self.batch.rows();
            if got == 0 {
                std::mem::swap(out, &mut self.batch);
            } else if got + n <= BATCH_ROWS {
                if out.sel.is_some() {
                    *out = out.compact();
                }
                for (to, c) in out.columns.iter_mut().zip(&self.batch.columns) {
                    to.extend_from(c, self.batch.live())?;
                }
                out.len += n;
            } else {
                self.waiting = true;
                break;
            }
            got += n;
        }
        self.gave += got;
        Ok(got > 0)
    }

    /// Reads on until there are rows in `batch`, which are then of the work too; false at the end.
    fn more(&mut self, lazy: &Lazy<'_>) -> Result<bool> {
        let cx = lazy.context();
        loop {
            cx.check()?;
            if self.op.next(&cx, &mut self.batch)? {
                if let Some(seen) = &mut self.seen {
                    seen.keep_new(&mut self.batch, &cx)?;
                }
                if self.batch.rows() > 0 {
                    if let (Some(w), InitValue::Recursion(r)) = (lazy.watch, &lazy.init[self.index])
                    {
                        w.gave(r, self.batch.rows());
                    }
                    self.added.add(&self.batch, &self.held)?;
                    return Ok(true);
                }
            } else if self.added.filled == 0 {
                return Ok(false);
            } else {
                self.step(lazy)?;
            }
        }
    }

    /// Begins the next step, which reads what the last one added.
    fn step(&mut self, lazy: &Lazy<'_>) -> Result<()> {
        let [work, others @ ..] = &self.step[..] else {
            return Ok(());
        };
        lazy.kept.rows[*work].borrow_mut().work(&mut self.added);
        self.added.clear();
        others.iter().for_each(|&i| lazy.kept.forget(i));
        if self.stepping && self.op.again() {
            return Ok(());
        }
        self.stepping = true;
        if let InitValue::Recursion(r) = &lazy.init[self.index] {
            let with = Building {
                budget: lazy.budget,
                shared: lazy.shared,
                eyes: lazy.watched(),
                step: &self.step,
            };
            self.op = with.whole(&r.step, &self.node)?;
        }
        Ok(())
    }
}
