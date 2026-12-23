//! Rows read for a filter: the columns it reads of every row, the others of those it keeps.

use std::sync::Arc;

use super::block::keep;
use super::prefix::Prefix;
use super::{Block, Fields};
use crate::batch::Column;
use crate::error::Result;
use crate::ops::RowCursor;
use crate::types::{Field, packed};

/// How many columns of a fixed width a row must have behind those a filter reads for a second walk
/// to cost less than it spares: when the first one has a loop of its own ([`Prefix`]), and when not.
///
/// [`Prefix`]: super::prefix::Prefix
const WORTH: [u32; 2] = [4, 12];

/// Row values under a filter. While it keeps few of them, a row is walked only as far as the
/// filter reads; the rows kept are then walked for the other columns. While it keeps most, each
/// row is walked once, for all of its columns.
#[derive(Debug)]
pub struct Late {
    /// Finds every wanted column.
    all: Block,
    /// Finds those that the filter reads, if that is worth a walk of its own.
    tested: Option<Block>,
    /// Whether the rows at hand were walked for the filter alone.
    apart: bool,
}

impl Late {
    /// For rows of `schema`, whose `wanted` columns will be read, the `tested` ones among them
    /// by a filter; none without one. Of the documents in a column with `fields` it reads those alone.
    pub fn new(
        schema: &[Field],
        wanted: &[bool],
        tested: &[bool],
        fields: &[Option<Arc<Fields>>],
    ) -> Late {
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
        let prefix = end <= Prefix::MOST && schema.iter().take(end).all(|f| cost(f) == 1);
        let filters = end > 0 && spared >= WORTH[usize::from(!prefix)];
        Late {
            all: Block::new(schema, wanted).with_fields(fields),
            tested: filters.then(|| Block::new(schema, tested).with_fields(fields)),
            apart: filters,
        }
    }

    /// Reads the columns that `which` chooses, of each of `rows`, into `cols`, the table's
    /// columns: those of the filter, or all.
    pub fn first(
        &mut self,
        rows: &[&[u8]],
        cols: &mut [Column],
        which: impl Fn(usize) -> bool,
    ) -> Result<()> {
        let block = self.tested.as_mut().filter(|_| self.apart);
        let block = block.unwrap_or(&mut self.all);
        block.walk(rows, &which)?;
        block.read(rows, cols, None, which)
    }

    /// Reads the columns that `which` chooses once the filter kept `kept` of the same `rows`: of
    /// those alone if `few`, or of every row.
    pub fn rest(
        &mut self,
        rows: &[&[u8]],
        cols: &mut [Column],
        (kept, few): (&[u32], bool),
        which: impl Fn(usize) -> bool,
    ) -> Result<()> {
        let apart = std::mem::replace(&mut self.apart, kept.len() * 2 < rows.len());
        let kept = few.then_some(kept);
        if !apart || self.tested.is_none() {
            return self.all.read(rows, cols, kept, which);
        }
        let Some(kept) = kept else {
            self.all.walk(rows, &which)?;
            return self.all.read(rows, cols, None, which);
        };
        self.all.walk_some(rows, kept, &which)?;
        self.all.read(rows, cols, Some(kept), which)
    }
}

/// Rows of a cursor that lends one at a time, copied to be read together.
#[derive(Debug, Default)]
pub struct Gathered {
    bytes: Vec<u8>,
    ends: Vec<usize>,
}

impl Gathered {
    /// How many bytes of rows are read together: they stay in the processor's cache, and rows of
    /// large documents are not held by the thousand.
    pub const FULL: usize = 1 << 18;

    /// Puts the next rows of `cursor` into `rows`, at most `max` and none only at its end:
    /// copies of them, unless it lends many at once.
    pub fn fill<'a>(
        &'a mut self,
        cursor: &'a mut dyn RowCursor,
        max: usize,
        rows: &mut Vec<&'a [u8]>,
    ) -> Result<()> {
        if cursor.lends() {
            return cursor.rows(max, rows);
        }
        self.bytes.clear();
        self.ends.clear();
        while self.ends.len() < max && self.bytes.len() < Self::FULL {
            let Some(row) = cursor.next_row()? else {
                break;
            };
            keep(&mut self.bytes, row);
            self.ends.push(self.bytes.len());
        }
        let mut from = 0;
        rows.extend(self.ends.iter().map(|&to| {
            let row = &self.bytes[from..to];
            from = to;
            row
        }));
        Ok(())
    }
}
