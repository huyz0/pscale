//! A join whose right side is a subquery that reads the row on the left (`LATERAL`): it runs for each.

use std::sync::Arc;

use super::{BoxedOp, Context, OUT_ROWS, Operator};
use crate::batch::{Batch, Column, Sel, Values};
use crate::error::Result;
use crate::eval::{Val, eval};
use crate::expr::Expr;
use crate::types::{Datum, Schema, SqlType};

/// What the texts of a batch may take before it goes up, however few its rows; one row may take more.
const OUT_BYTES: usize = 1 << 20;

/// Each row of `input` beside those that a subquery gives for it.
pub(super) struct Lateral {
    input: BoxedOp,
    /// The init value that the subquery is, and what it reads of a row.
    index: usize,
    args: Vec<(Expr, SqlType)>,
    /// `LEFT JOIN`: a row without any gets nulls beside it.
    outer: bool,
    schema: Arc<Schema>,
    /// How many rows are enough for a batch.
    most: usize,
    /// The rows of the left, and which of the live ones is next.
    left: Batch,
    live: Vec<u32>,
    at: usize,
    /// Whether the rows of the one before `at` are being read, and whether it had any.
    open: bool,
    had: bool,
    right: Batch,
    /// The live rows of `right` that are yet to be given, from `given` on.
    waiting: Vec<u32>,
    given: usize,
    /// The left row as often as it is given.
    repeat: Vec<u32>,
}

/// How long the texts of `b` are, or those of its row `i`.
fn texts(b: &Batch, i: Option<usize>) -> usize {
    let of = |c: &Column| match (&c.values, i) {
        (Values::Bytes { data, .. }, None) => data.len(),
        (v @ Values::Bytes { .. }, Some(i)) => v.bytes(i).len(),
        _ => 0,
    };
    b.columns.iter().map(of).sum()
}

impl Lateral {
    pub(super) fn new(
        input: BoxedOp,
        (index, args): (usize, Vec<(Expr, SqlType)>),
        outer: bool,
        schema: Arc<Schema>,
    ) -> Lateral {
        Lateral {
            input,
            index,
            args,
            outer,
            schema,
            most: OUT_ROWS,
            left: Batch::empty(),
            live: Vec::new(),
            at: 0,
            open: false,
            had: false,
            right: Batch::empty(),
            waiting: Vec::new(),
            given: 0,
            repeat: Vec::new(),
        }
    }

    /// Adds left row `i` beside as many of the rows of `right` that wait as `room` bytes are for, one
    /// at least, or beside nulls, to `out`.
    fn add(&mut self, i: u32, nulls: bool, room: usize, out: &mut Batch) -> Result<()> {
        let waiting = &self.waiting[self.given..];
        let n = if nulls {
            1
        } else {
            let right = texts(&self.right, None) / self.right.len.max(1);
            let each = texts(&self.left, Some(i as usize)) + right;
            let most = room.checked_div(each).unwrap_or(waiting.len());
            most.clamp(1, waiting.len())
        };
        self.repeat.clear();
        self.repeat.resize(n, i);
        let (left, right) = out.columns.split_at_mut(self.left.columns.len());
        for (to, c) in left.iter_mut().zip(&self.left.columns) {
            to.extend_from(c, Sel::Some(&self.repeat))?;
        }
        if nulls {
            for to in right {
                to.push(&Datum::Null)?;
            }
        } else {
            for (to, c) in right.iter_mut().zip(&self.right.columns) {
                to.extend_from(c, Sel::Some(&waiting[..n]))?;
            }
            self.given += n;
        }
        out.len += n;
        Ok(())
    }
}

impl Operator for Lateral {
    fn schema(&self) -> &Arc<Schema> {
        &self.schema
    }

    fn next(&mut self, cx: &Context<'_>, out: &mut Batch) -> Result<bool> {
        let lazy = cx.env.init.lazy(self.index)?;
        let columns = self.schema.iter().map(|f| Column::with_capacity(f.ty, 0));
        *out = Batch {
            columns: columns.collect::<Result<_>>()?,
            ..Batch::empty()
        };
        while out.len < self.most {
            let room = OUT_BYTES.saturating_sub(texts(out, None));
            if room == 0 {
                break;
            }
            if self.given < self.waiting.len() {
                self.add(self.live[self.at - 1], false, room, out)?;
                continue;
            }
            if self.open {
                let i = self.live[self.at - 1];
                if !lazy.pull(self.index, &mut self.right)? {
                    self.open = false;
                    if self.outer && !self.had {
                        self.add(i, true, room, out)?;
                    }
                } else if self.right.rows() > 0 {
                    self.had = true;
                    self.waiting.clear();
                    self.given = 0;
                    let waiting = &mut self.waiting;
                    self.right.live().for_each(|i| waiting.push(i as u32));
                }
                continue;
            }
            if self.at == self.live.len() {
                // Those found go up first: the reader may want no more.
                if out.len > 0 {
                    return Ok(true);
                }
                if !self.input.next(cx, &mut self.left)? {
                    return Ok(false);
                }
                self.at = 0;
                self.live.clear();
                let live = &mut self.live;
                self.left.live().for_each(|i| live.push(i as u32));
                continue;
            }
            let one = [self.live[self.at]];
            let args = self.args.iter();
            let args = args.map(|(e, _)| eval(e, &self.left, Sel::Some(&one), &cx.env));
            let args: Vec<Val<'_>> = args.collect::<Result<_>>()?;
            lazy.open(self.index, &args, one[0] as usize)?;
            self.at += 1;
            (self.open, self.had) = (true, false);
        }
        Ok(true)
    }

    fn rest(&mut self) {
        self.input.rest();
    }

    fn expect(&mut self, rows: usize) {
        self.input.expect(rows);
    }

    fn bound(&mut self, rows: u64) {
        // The rows after them may fail, and nobody asks for those.
        let rows = usize::try_from(rows).unwrap_or(OUT_ROWS);
        self.most = rows.clamp(1, OUT_ROWS);
    }

    fn again(&mut self) -> bool {
        self.most = OUT_ROWS;
        self.live.clear();
        self.waiting.clear();
        (self.at, self.given, self.open) = (0, 0, false);
        self.input.again()
    }
}
