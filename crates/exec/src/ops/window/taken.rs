//! Values that a function takes from other rows, and which rows a frame has.

use super::args::Args;
use super::calls::{Results, View};
use super::frame::Hole;
use super::marks::Span;
use crate::batch::Column;
use crate::error::{ExecError, Result};
use crate::types::SqlType;

/// Values taken from rows of a column, some null, some from another column.
pub(super) struct Taken<'a> {
    view: &'a View<'a>,
    value: usize,
    or: Option<usize>,
    picks: Vec<u32>,
    /// Which picks are of `or`.
    others: Vec<u32>,
}

impl<'a> Taken<'a> {
    pub(super) fn new(view: &'a View<'a>, value: usize, or: Option<usize>, n: usize) -> Taken<'a> {
        Taken {
            view,
            value,
            or,
            picks: Vec::with_capacity(n),
            others: Vec::new(),
        }
    }

    pub(super) fn null(&mut self) -> Result<()> {
        self.picks.push(Column::NO_ROW);
        Ok(())
    }

    fn take(&mut self, arg: usize, row: i64) -> Result<()> {
        if !self.view.args.good(arg)
            && let Some((_, e)) = self.view.args.bad(arg, row, row + 1)
        {
            return Err(e.clone());
        }
        self.picks.push((row - self.view.base) as u32);
        Ok(())
    }

    pub(super) fn row(&mut self, row: i64) -> Result<()> {
        self.take(self.value, row)
    }

    /// The value for `row` where there is none to take.
    pub(super) fn other(&mut self, row: i64) -> Result<()> {
        let Some(or) = self.or else {
            return self.null();
        };
        self.take(or, row)?;
        self.others.push(self.picks.len() as u32 - 1);
        Ok(())
    }

    pub(super) fn done(self, ty: SqlType) -> Result<Results> {
        self.end(ty, None)
    }

    pub(super) fn failed(self, ty: SqlType, e: ExecError) -> Result<Results> {
        self.end(ty, Some(e))
    }

    fn end(mut self, ty: SqlType, error: Option<ExecError>) -> Result<Results> {
        let n = self.picks.len();
        let rows = self.others.iter().map(|&i| self.picks[i as usize]);
        let rows: Vec<u32> = rows.collect();
        for &i in &self.others {
            self.picks[i as usize] = Column::NO_ROW;
        }
        let mut c = self.view.column(self.value).pick(&self.picks)?;
        if let Some(or) = self.or
            && !rows.is_empty()
        {
            // The others behind them, then each in its place.
            c.extend_from(self.view.column(or), crate::batch::Sel::Some(&rows))?;
            let mut places: Vec<u32> = (0..n as u32).collect();
            for (at, &i) in self.others.iter().enumerate() {
                places[i as usize] = (n + at) as u32;
            }
            c = c.gather(&places);
        }
        c.ty = ty;
        Ok((c, error.map(|e| (n, e))))
    }
}

/// The parts of a frame that its hole leaves.
fn pieces(f: Span, hole: Option<&Hole>) -> [Span; 3] {
    let none = Span { from: 0, to: 0 };
    let Some(h) = hole else {
        return [f, none, none];
    };
    let but = match (f.from..f.to).contains(&h.but) {
        true => Span {
            from: h.but,
            to: h.but + 1,
        },
        false => none,
    };
    let before = f.to.min(h.rows.from);
    let after = f.from.max(h.rows.to);
    [
        Span {
            from: f.from,
            to: before.max(f.from),
        },
        but,
        Span {
            from: after,
            to: f.to.max(after),
        },
    ]
}

/// The frame's row `k`, from 0.
pub(super) fn nth(f: Span, hole: Option<&Hole>, mut k: i64) -> Option<i64> {
    for p in pieces(f, hole) {
        if k < p.to - p.from {
            return Some(p.from + k);
        }
        k -= p.to - p.from;
    }
    None
}

pub(super) fn last(f: Span, hole: Option<&Hole>) -> Option<i64> {
    let mut all = pieces(f, hole).into_iter().rev();
    all.find(|p| p.to > p.from).map(|p| p.to - 1)
}

/// Why the first row of the frame that argument `a` has no value for has none.
pub(super) fn bad_in<'a>(
    args: &'a Args,
    a: usize,
    f: Span,
    hole: Option<&Hole>,
) -> Option<&'a ExecError> {
    let mut all = pieces(f, hole).into_iter();
    all.find_map(|p| args.bad(a, p.from, p.to)).map(|(_, e)| e)
}
