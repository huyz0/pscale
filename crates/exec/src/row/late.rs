//! Rows read for a filter: the columns it reads of every row, the others of those it keeps.

use super::Block;
use crate::batch::{Column, offset};
use crate::error::Result;
use crate::ops::RowCursor;
use crate::types::{Field, packed};

/// How many columns of a fixed width a row must have for the walk over them to cost more than
/// putting the row aside.
const WORTH: u32 = 12;

/// Row values under a filter. While it keeps few of them, a row is walked only as far as the
/// filter reads and put aside whole; the rows kept are then walked for the other columns. While
/// it keeps most, each row is walked once, for all of its columns.
#[derive(Debug)]
pub struct Late {
    /// Finds every wanted column.
    all: Block,
    /// Finds those that the filter reads, if that is worth a walk of its own.
    tested: Option<Block>,
    /// Whether the rows held were walked for the filter alone.
    apart: bool,
    /// Those rows, one after the other, and where each ends.
    rows: Vec<u8>,
    ends: Vec<u32>,
}

impl Late {
    /// For rows of `schema`, whose `wanted` columns will be read, the `tested` ones among them
    /// by a filter; none without one.
    pub fn new(schema: &[Field], wanted: &[bool], tested: &[bool]) -> Late {
        let end = tested.iter().rposition(|t| *t).map_or(0, |i| i + 1);
        let last = wanted.iter().rposition(|w| *w).map_or(0, |i| i + 1);
        // What a walk of the columns after those that the filter reads costs, in narrow ones.
        let cost = |f: &Field| {
            if packed::width(f.ty.kind).is_some() {
                1
            } else {
                4
            }
        };
        let spared = schema.iter().take(last).skip(end).map(cost).sum::<u32>();
        let filters = end > 0 && spared >= WORTH;
        Late {
            all: Block::new(schema, wanted),
            tested: filters.then(|| Block::new(schema, tested)),
            apart: filters,
            rows: Vec::new(),
            ends: Vec::new(),
        }
    }

    /// Replaces its rows with the next ones of `cursor`, at most `max`: how many there are, and
    /// whether the cursor is at its end.
    pub fn fill(&mut self, cursor: &mut dyn RowCursor, max: usize) -> Result<(usize, bool)> {
        let Some(tested) = self.tested.as_mut().filter(|_| self.apart) else {
            let end = self.all.fill(cursor, max)?;
            return Ok((self.all.len(), end));
        };
        tested.clear();
        self.rows.clear();
        self.ends.clear();
        while tested.len() < max && self.rows.len() < Block::FULL {
            let Some(row) = cursor.next_row()? else {
                return Ok((tested.len(), true));
            };
            tested.push(row)?;
            super::block::keep(&mut self.rows, row);
            self.ends.push(offset(self.rows.len())?);
        }
        Ok((tested.len(), false))
    }

    /// Reads the columns that `which` chooses, of every row, into `cols`, the table's columns.
    pub fn first(&mut self, cols: &mut [Column], which: impl Fn(usize) -> bool) -> Result<()> {
        let block = self.tested.as_mut().filter(|_| self.apart);
        block.unwrap_or(&mut self.all).read(cols, None, which)
    }

    /// Reads the columns that `which` chooses once the filter kept the rows `kept` of `n`: of
    /// those alone if `few`, or of every row.
    pub fn rest(
        &mut self,
        cols: &mut [Column],
        (kept, n): (&[u32], usize),
        few: bool,
        which: impl Fn(usize) -> bool,
    ) -> Result<()> {
        let apart = std::mem::replace(&mut self.apart, kept.len() * 2 < n);
        if !apart || self.tested.is_none() {
            return self.all.read(cols, few.then_some(kept), which);
        }
        self.all.clear();
        let mut add = |r: usize| {
            let from = r.checked_sub(1).map_or(0, |r| self.ends[r]);
            self.all
                .push(&self.rows[from as usize..self.ends[r] as usize])
        };
        match few {
            true => kept.iter().try_for_each(|&r| add(r as usize))?,
            false => (0..n).try_for_each(add)?,
        }
        self.all.read(cols, None, which)
    }
}
