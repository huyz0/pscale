//! A full join's right rows without a pair, given once the left side is over.

use super::Join;
use crate::batch::{Batch, Column};
use crate::error::Result;
use crate::ops::{Context, OUT_ROWS};
use crate::plan::JoinKind;
use crate::types::Datum;

/// Which rows of the right side have a pair, and which of the others were given.
#[derive(Default)]
pub(super) struct Met {
    rows: Vec<bool>,
    /// Rows after these and the null row, which have a null key and so no pair.
    alone: usize,
    /// The next to look at.
    at: usize,
}

impl Met {
    /// For a right side of `rows` that may have a pair and `alone` that cannot.
    pub(super) fn start(&mut self, rows: usize, alone: usize) {
        self.rows.clear();
        self.rows.resize(rows, false);
        (self.alone, self.at) = (alone, 0);
    }

    /// These right rows have a pair.
    pub(super) fn these(&mut self, rows: impl Iterator<Item = u32>) {
        for r in rows {
            self.rows[r as usize] = true;
        }
    }

    /// Starts over with the same right side.
    pub(super) fn forget(&mut self) {
        self.rows.fill(false);
        self.at = 0;
    }

    /// Adds the next rows without a pair to `to`, `most` at most.
    fn next(&mut self, most: usize, to: &mut Vec<u32>) {
        let rows = self.rows.len();
        while self.at < rows && to.len() < most {
            if !self.rows[self.at] {
                to.push(self.at as u32);
            }
            self.at += 1;
        }
        // The null row is none of them.
        let end = rows + 1 + self.alone;
        if self.at >= rows && to.len() < most {
            let from = self.at.max(rows + 1);
            let to_row = end.min(from + most - to.len());
            to.extend(from as u32..to_row as u32);
            self.at = to_row;
        }
    }
}

impl Join {
    /// After the left side: the next right rows of a full join that have no pair, beside nulls.
    pub(super) fn unmet(&mut self, cx: &Context<'_>, out: &mut Batch) -> Result<bool> {
        if self.kind != JoinKind::Full {
            return Ok(false);
        }
        if let Some(right) = self.right.take() {
            // The left side had no row.
            self.build(right, true, cx)?;
        }
        self.pr.clear();
        self.met.next(OUT_ROWS, &mut self.pr);
        if self.pr.is_empty() {
            return Ok(false);
        }
        self.pl.clear();
        self.pl.resize(self.pr.len(), 0);
        let mut nulls = Batch::empty();
        for f in self.left.schema().iter() {
            let mut c = Column::with_capacity(f.ty, 1)?;
            c.push(&Datum::Null)?;
            nulls.columns.push(c);
        }
        nulls.len = 1;
        self.probe = nulls;
        self.pairs(out)?;
        // It is read into again if the join starts over.
        self.probe = Batch::empty();
        Ok(true)
    }
}
