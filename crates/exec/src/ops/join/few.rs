//! A join of a few rows of one side to a table that finds rows by the join's keys: only those are
//! read of it. The plan cannot tell how many rows a side has, so the join looks as it runs.

use std::sync::Arc;

use super::Join;
use crate::batch::{Batch, Column, Sel};
use crate::error::{ExecError, Result};
use crate::expr::Expr;
use crate::memory::MemoryBudget;
use crate::ops::{BoxedOp, Context, Lacked, OUT_ROWS, Wanted, WantedKeys};
use crate::plan::JoinKind;
use crate::types::Datum;

/// Left batches read before the right side to see whether the left has few rows. A filter that
/// few rows pass leaves most of them empty.
const LOOK: usize = 64;

/// Bytes of keys that are looked up at most. With longer ones the table is read whole.
const KEY_BYTES: usize = 1 << 20;

/// What the left side gave after the batch being probed.
pub(super) enum Ahead {
    Batch(Batch),
    Error(ExecError),
    End,
}

impl Join {
    /// The key columns of the side with keys `of`, where the other side's key is a column of the
    /// same type.
    fn places(&self, of: &[Expr], from: &[Expr], types: [&BoxedOp; 2]) -> Vec<Option<usize>> {
        let ty = |op: &BoxedOp, i: usize| op.schema()[i].ty;
        let place = |(a, b): (&Expr, &Expr)| {
            let (a, b) = (column(a)?, column(b)?);
            (ty(types[0], a) == ty(types[1], b)).then_some(a)
        };
        of.iter().zip(from).map(place).collect()
    }

    /// Before anything is read: reads the right side first where the left may then be read by its
    /// keys, unless the right may be read by the left's. Whether it did.
    pub(super) fn right_first(&mut self, cx: &Context<'_>) -> Result<bool> {
        let columns: Vec<_> = self.left_keys.iter().map(column).collect();
        if !self.may_ask_left() || !self.left.finds(&columns) {
            return Ok(false);
        }
        let columns: Vec<_> = self.right_keys.iter().map(column).collect();
        let Some(right) = self.right.take_if(|r| !r.finds(&columns)) else {
            return Ok(false);
        };
        self.build(right, true, cx)?;
        self.ask_left(cx)?;
        Ok(true)
    }

    fn may_ask_left(&self) -> bool {
        matches!(self.kind, JoinKind::Inner | JoinKind::Semi)
    }

    /// Before the right side is read: asks it for the left's keys only, if it finds rows by them
    /// and the left has few. Whether it is to give all its rows.
    pub(super) fn ask_right(&mut self, right: &mut BoxedOp, cx: &Context<'_>) -> Result<bool> {
        let columns = self.places(&self.right_keys, &self.left_keys, [right, &self.left]);
        // `NOT IN` asks for more of its right side: whether it has a row, and a null. A full join
        // gives all of it.
        let all = matches!(self.kind, JoinKind::NotIn | JoinKind::Full);
        if all || !right.finds(&columns) || !self.few_left(cx)? {
            return Ok(true);
        }
        let key = |(e, place): (&Expr, &Option<usize>)| match (e, place) {
            (Expr::Column(i), Some(_)) => Some(&self.probe.columns[*i]),
            _ => None,
        };
        let keys = self.left_keys.iter().zip(&columns).map(key).collect();
        match wanted(keys, self.probe.live(), cx) {
            Some(keys) => {
                self.asks[1] = true;
                right.only(&Wanted { columns, keys }).map(|()| false)
            }
            None => Ok(true),
        }
    }

    /// After the right side is read: if it has few rows and the left side finds rows by their
    /// keys, has it start, or start over, with those only. Whether it did.
    pub(super) fn ask_left(&mut self, cx: &Context<'_>) -> Result<bool> {
        if self.build.rows == 0
            || self.build.rows > OUT_ROWS
            || matches!(self.ahead, Some(Ahead::End))
            || !self.may_ask_left()
        {
            return Ok(false);
        }
        let ty = |k: usize| self.build.keys[k].ty;
        let left = self.left.schema();
        let same = |(k, e): (usize, &Expr)| column(e).filter(|i| left[*i].ty == ty(k));
        let columns: Vec<_> = self.left_keys.iter().enumerate().map(same).collect();
        let finds = self.left.finds(&columns);
        // Nobody to tell.
        if !finds && !cx.env.session.is_some_and(|s| s.server().is_some()) {
            return Ok(false);
        }
        if !finds {
            let keys = Arc::new(Lacked::new(self.build.rows as u64));
            self.left.lacks(&columns, &keys);
            self.lacked = Some(keys);
            return Ok(false);
        }
        let key = |(c, place): (_, &Option<usize>)| place.map(|_| c);
        let keys = self.build.keys.iter().zip(&columns).map(key).collect();
        let Some(keys) = wanted(keys, Sel::All(self.build.rows), cx) else {
            return Ok(false);
        };
        self.asks[0] = true;
        self.left.only(&Wanted { columns, keys })?;
        self.ahead = None;
        Ok(true)
    }

    /// Gives a long scan of the left side the keys that it would count the rows of.
    pub(super) fn answer(&self) {
        if let Some(keys) = &self.lacked {
            keys.answer(&self.build.keys);
        }
    }

    /// Reads on in the left side, its rows together in the batch to probe, until it is over or has
    /// more than a batch. Whether it is over.
    fn few_left(&mut self, cx: &Context<'_>) -> Result<bool> {
        let mut next = Batch::empty();
        let mut ours = false;
        for _ in 0..LOOK {
            match self.left.next(cx, &mut next) {
                Ok(true) => {}
                Ok(false) => {
                    self.ahead = Some(Ahead::End);
                    return Ok(true);
                }
                // The rows before it come first.
                Err(e) => {
                    self.ahead = Some(Ahead::Error(e));
                    return Ok(false);
                }
            }
            if next.rows() == 0 {
                continue;
            }
            if self.probe.rows() + next.rows() > OUT_ROWS {
                self.ahead = Some(Ahead::Batch(next));
                return Ok(false);
            }
            if !ours {
                self.probe = together(&self.probe)?;
                ours = true;
            }
            for (to, c) in self.probe.columns.iter_mut().zip(&next.columns) {
                to.extend_from(c, next.live())?;
            }
            self.probe.len += next.rows();
        }
        Ok(false)
    }
}

/// The column that `e` is.
fn column(e: &Expr) -> Option<usize> {
    match e {
        Expr::Column(i) => Some(*i),
        _ => None,
    }
}

/// The live rows of `b` alone.
fn together(b: &Batch) -> Result<Batch> {
    let mut to = Batch::empty();
    for c in &b.columns {
        let mut column = Column::with_capacity(c.ty, OUT_ROWS)?;
        column.extend_from(c, b.live())?;
        to.columns.push(column);
    }
    to.len = b.rows();
    Ok(to)
}

/// The values of `keys` in each row of `sel`, without the rows that have a null; none if they take
/// too much memory. A part that is no column of the other side is null, and not read.
fn wanted(keys: Vec<Option<&Column>>, sel: Sel<'_>, cx: &Context<'_>) -> Option<Arc<WantedKeys>> {
    let (mut rows, mut bytes) = (Vec::new(), 0);
    sel.for_each(|i| {
        if bytes <= KEY_BYTES && keys.iter().flatten().all(|c| c.is_valid(i)) {
            let value = |c: &Option<&Column>| c.map_or(Datum::Null, |c| c.datum(i));
            let row: Vec<Datum> = keys.iter().map(value).collect();
            let long = |v: &Datum| v.bytes().map_or(0, <[u8]>::len);
            bytes += size_of_val(&row) + size_of_val(&row[..]);
            bytes += row.iter().map(long).sum::<usize>();
            rows.push(row);
        }
    });
    // The scan orders their parts as its index has them, and storage makes its own keys of them.
    let mut held = cx.env.budget.map(MemoryBudget::reservation);
    let fits = bytes <= KEY_BYTES && held.as_mut().is_none_or(|h| h.grow(3 * bytes).is_ok());
    fits.then(|| Arc::new(WantedKeys { rows, held }))
}
