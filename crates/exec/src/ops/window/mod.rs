//! Window functions over rows that come sorted by partition and order: Postgres's `WindowAgg`.
//! Rows are kept as columns until all that their functions read has come (for many that is the
//! row itself or its peers, for others its partition), then a batch of them is given with each
//! function's results as a column of its own. Rows that nobody reads again are dropped.
//!
//! Where a function fails for a row, the rows before it are given first.

mod args;
mod buckets;
mod calls;
mod frame;
#[cfg(test)]
mod kept_tests;
mod marks;
mod range;
mod taken;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use super::fields::pass;
use super::{BoxedOp, Context, OUT_ROWS, Operator};
use crate::batch::{Batch, Column};
use crate::error::{ExecError, Result};
use crate::eval::room::Room;
use crate::expr::{Expr, Frame, WindowFunc};
use crate::memory::{MemoryBudget, Reservation};
use crate::plan::SortKey;
use crate::types::Schema;
use args::Args;
use calls::{Call, View};
use frame::{Ahead, Chunk, Framer};
use marks::Marks;

pub(super) use frame::Hole;
pub(super) use marks::Span;

/// Results of one row that take more than this part of the budget are given a few rows at a time.
const PART: usize = 16;

/// The window operator.
pub struct Window {
    input: BoxedOp,
    schema: Arc<Schema>,
    /// The columns that tell partitions apart, and rows in them.
    partition: Vec<usize>,
    order: Vec<usize>,
    funcs: Vec<WindowFunc>,
    framer: Framer,
    args: Args,
    /// Once a row has come.
    calls: Option<Vec<Call>>,
    ahead: Ahead,
    opened: bool,
    /// The kept rows, from number `base` on.
    rows: Vec<Column>,
    base: i64,
    marks: Marks,
    /// The next row to give, and the partition and group of the one before.
    at: i64,
    place: (i64, i64),
    chunk: Chunk,
    pending: Option<ExecError>,
    held: Reservation,
    work: Reservation,
}

impl Window {
    /// Computes `funcs` over `frame` for each row of `input`, which come sorted by the columns
    /// `partition` and then by `order`, whose expressions are columns.
    pub fn new(
        input: BoxedOp,
        partition: &[usize],
        order: &[SortKey],
        frame: &Frame,
        funcs: Vec<WindowFunc>,
        schema: impl Into<Arc<Schema>>,
        budget: &MemoryBudget,
    ) -> Window {
        let columns = order.iter().filter_map(|k| match k.expr {
            Expr::Column(i) => Some(i),
            _ => None,
        });
        let columns: Vec<usize> = columns.collect();
        Window {
            args: Args::new(input.schema().len()),
            input,
            schema: schema.into(),
            partition: partition.to_vec(),
            framer: Framer::new(frame, &columns, order),
            order: columns,
            funcs,
            calls: None,
            ahead: Ahead::default(),
            opened: false,
            rows: Vec::new(),
            base: 0,
            marks: Marks::default(),
            at: 0,
            place: (0, 0),
            chunk: Chunk::default(),
            pending: None,
            held: budget.reservation(),
            work: budget.reservation(),
        }
    }

    /// Readies the functions, once there is a row.
    fn start(&mut self, cx: &Context<'_>) -> Result<()> {
        let input = Arc::clone(self.input.schema());
        let grows = self.framer.grows();
        let args = &mut self.args;
        let calls = self.funcs.iter();
        let calls = calls.map(|f| Call::new(f, args, &input, grows, &cx.env));
        let calls: Vec<Call> = calls.collect::<Result<_>>()?;
        let own = calls.iter().map(Call::ahead);
        self.ahead = own.fold(Ahead::default(), Ahead::and);
        if calls.iter().any(Call::framed) {
            self.ahead = self.ahead.and(self.framer.ahead());
        }
        self.calls = Some(calls);
        Ok(())
    }

    /// Takes in the rows of `b`.
    fn absorb(&mut self, b: &Batch, cx: &Context<'_>) -> Result<()> {
        let sel = b.live();
        if sel.is_empty() {
            return Ok(());
        }
        if self.calls.is_none() {
            self.start(cx)?;
        }
        let inputs = b.columns.len();
        let had = (self.marks.end - self.base) as usize;
        if self.rows.is_empty() {
            let input = self.input.schema().iter().map(|f| f.ty);
            let columns = input.map(|ty| Column::with_capacity(ty, 0));
            self.rows = columns.collect::<Result<_>>()?;
        }
        let held = &mut self.held;
        for (to, from) in self.rows.iter_mut().zip(&b.columns) {
            to.reserve_for(from, sel, |n| held.grow(n))?;
            to.extend_from(from, sel)?;
        }
        let rows = &mut self.rows;
        let mut give = |at: usize, c: &Column| {
            if at == rows.len() {
                rows.push(Column::with_capacity(c.ty, 0)?);
            }
            rows[at].reserve_for(c, sel, |n| held.grow(n))?;
            rows[at].extend_from(c, sel)
        };
        self.args
            .compute(b, self.marks.end, inputs, &cx.env, &mut give)?;
        self.args.weigh(&self.rows, had);
        let to = had + sel.len();
        let keys = (&self.partition[..], &self.order[..]);
        self.marks.add(&self.rows, had, to, keys);
        self.settle()
    }

    /// Reserves what is held, no more.
    fn settle(&mut self) -> Result<()> {
        let rows: usize = self.rows.iter().map(Column::heap_bytes).sum();
        let calls = self.calls.iter().flatten().map(Call::bytes);
        let calls: usize = calls.sum();
        let own = self.marks.bytes() + self.chunk.bytes() + self.args.bytes();
        self.held.resize(rows + calls + own)
    }

    /// Gives rows `at..to`, or fewer.
    fn give(&mut self, mut to: i64, cx: &Context<'_>, out: &mut Batch) -> Result<()> {
        let calls = self.calls.as_mut().expect("a row has come");
        let view = View {
            columns: &self.rows,
            base: self.base,
            args: &self.args,
            marks: &self.marks,
        };
        let widest: usize = calls.iter().map(|c| c.widest(&self.args)).sum();
        if let Some(room) = (self.held.budget().limit() / PART).checked_div(widest) {
            to = to.min(self.at + room.max(1) as i64);
        }
        self.chunk.place(&self.marks, self.place, self.at, to);
        let mut good = (to - self.at) as usize;
        let mut failed = None;
        if calls.iter().any(Call::framed) {
            let rows = (&self.rows[..], self.base);
            let found = self
                .framer
                .find(&mut self.chunk, &self.marks, rows, &cx.env);
            if let Err(e) = found {
                good = match self.chunk.of.len() {
                    0 => self.chunk.frames.len(),
                    n => n,
                };
                self.chunk.places.truncate(good);
                failed = Some(e);
            }
        }
        let mut results = Vec::with_capacity(calls.len());
        // Of functions that fail for one row, those that are no aggregates come first.
        let mut by_aggregate = false;
        for call in calls.iter_mut() {
            let (mut c, error) = call.run(&self.chunk, &view, cx, &mut self.work)?;
            if let Some((row, e)) = error
                && (row < good || (row == good && by_aggregate && !call.aggregates()))
            {
                (good, failed) = (row, Some(e));
                by_aggregate = call.aggregates();
            }
            let mut room = Room::new(cx.env.budget);
            room.fit(c.heap_bytes())?;
            c.charge = room.charge();
            results.push(c);
        }
        self.work.resize(0)?;
        self.pending = failed;
        let inputs = self.input.schema().len();
        let from = (self.at - self.base) as usize;
        out.sel = None;
        out.len = good;
        out.columns.truncate(inputs);
        for (i, c) in self.rows[..inputs].iter().enumerate() {
            let kind = |c: &Column| std::mem::discriminant(&c.values);
            match out.columns.get_mut(i) {
                Some(to) if to.charge.is_none() && kind(to) == kind(c) => {
                    super::basic::reset(to);
                    to.ty = c.ty;
                }
                Some(to) => *to = Column::with_capacity(c.ty, good)?,
                None => out.columns.push(Column::with_capacity(c.ty, good)?),
            }
            out.columns[i].extend_range(c, from, from + good)?;
        }
        for c in &mut results {
            if c.len() > good {
                c.truncate(good);
            }
        }
        out.columns.append(&mut results);
        if good > 0 {
            self.place = self.chunk.places[good - 1];
            self.at += good as i64;
        }
        self.settle()
    }

    /// Drops the rows that nobody reads again, once they are most.
    fn drop_read(&mut self) -> Result<()> {
        let Some(calls) = &self.calls else {
            return Ok(());
        };
        let part = self.marks.part(self.place.0).from;
        let mut low = calls.iter().map(|c| c.low(self.at, part)).min();
        if calls.iter().any(Call::framed)
            && let Some(last) = self.chunk.frames.last()
        {
            let rereads = calls.iter().any(Call::rereads);
            low = low.min(Some(self.framer.low(*last, rereads)));
        }
        // The next row that comes is compared with the last.
        let low = low.unwrap_or(self.at).min(self.at).min(self.marks.end - 1);
        let read = (low - self.base).max(0) as usize;
        let kept = (self.marks.end - self.base) as usize - read;
        if read < OUT_ROWS || read < kept {
            return Ok(());
        }
        for c in &mut self.rows {
            c.drop_front(read);
        }
        self.args.weigh(&self.rows, 0);
        self.base += read as i64;
        self.args.forget(self.base);
        let group = self.framer.low_group(self.place);
        self.marks.forget(self.place.0, group);
        self.settle()
    }
}

impl Operator for Window {
    fn schema(&self) -> &Arc<Schema> {
        &self.schema
    }

    fn rest(&mut self) {
        self.input.rest();
    }

    fn fields(&mut self, column: usize, names: Vec<Expr>) {
        let own = self.funcs.iter().flat_map(WindowFunc::exprs);
        let own: Vec<&Expr> = own.collect();
        let key = self.partition.contains(&column) || self.order.contains(&column);
        if column < self.input.schema().len() && !key {
            pass(&mut *self.input, own.iter().copied(), column, names);
        }
    }

    fn again(&mut self) -> bool {
        (self.calls, self.opened, self.pending) = (None, false, None);
        self.args = Args::new(self.input.schema().len());
        self.rows = Vec::new();
        self.marks = Marks::default();
        self.chunk = Chunk::default();
        (self.base, self.at, self.place) = (0, 0, (0, 0));
        self.held = self.held.none();
        self.work = self.work.none();
        self.input.again()
    }

    fn next(&mut self, cx: &Context<'_>, out: &mut Batch) -> Result<bool> {
        cx.check()?;
        if let Some(e) = self.pending.take() {
            return Err(e);
        }
        if !self.opened {
            self.framer.open(&cx.env)?;
            self.opened = true;
        }
        let mut b = Batch::empty();
        loop {
            let ready = self.ahead.ready(&self.marks);
            // Not a few rows at a time while more may come.
            if ready - self.at >= OUT_ROWS as i64 || (self.marks.done && ready > self.at) {
                self.give(ready.min(self.at + OUT_ROWS as i64), cx, out)?;
                self.drop_read()?;
                if let (0, Some(_)) = (out.len, &self.pending) {
                    return Err(self.pending.take().expect("there is one"));
                }
                return Ok(true);
            }
            if self.marks.done {
                return Ok(false);
            }
            if self.input.next(cx, &mut b)? {
                self.absorb(&b, cx)?;
            } else {
                self.marks.done = true;
            }
        }
    }
}
