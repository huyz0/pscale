//! Rows made of what a search index has, none of them looked up.

use std::sync::Arc;

use pscale_catalog::covered::Covered;
use pscale_exec::memory::Reservation;
use pscale_exec::ops::RowCursor;
use pscale_exec::plan::TableRef;
use pscale_exec::types::TypeKind;
use pscale_exec::{ExecError, Result};
use pscale_search::columns::Rows;

use crate::search::about::Included;

/// The bytes of rows made together, about: they stay in the processor's cache.
const BYTES: usize = 64 << 10;

/// How the rows of a table are made, as far as they are wanted, of the columns that an index has beside and of
/// their keys.
pub(super) struct Making {
    included: Arc<Included>,
    row: Covered,
    /// Which of the columns are wanted, by their number in the index, with their types.
    pub(super) columns: Vec<usize>,
    kinds: Vec<TypeKind>,
    /// Of the table's columns, a flag each.
    wanted: Vec<bool>,
}

impl Making {
    /// None if the index, which has the columns `beside` of `table`, does not have all that is `wanted`.
    pub(super) fn of(
        table: &TableRef,
        (included, beside): (&Arc<Included>, &[usize]),
        wanted: &[bool],
    ) -> Option<Making> {
        let row = Covered::beside(table, (&table.primary_key, beside), wanted)?;
        let is_wanted = |n: &usize| wanted[beside[*n]];
        // One that is there twice is read at its first place.
        let is_first = |n: &usize| !beside[..*n].contains(&beside[*n]);
        let columns = (0..beside.len()).filter(|n| is_wanted(n) && is_first(n));
        let columns: Vec<_> = columns.collect();
        let kind = |n: &usize| table.columns[beside[*n]].ty.kind;
        Some(Making {
            included: Arc::clone(included),
            row,
            kinds: columns.iter().map(kind).collect(),
            columns,
            wanted: wanted.to_vec(),
        })
    }

    /// Whether it reads the keys of the rows.
    pub(super) fn reads_keys(&self) -> bool {
        self.row.reads_entries()
    }
}

/// The rows themselves.
pub(super) struct Made {
    of: Making,
    rows: Rows,
    next: usize,
    _held: Reservation,
    /// Whether the reader wants a column that they were not made with.
    is_short: bool,
    /// The rows made last, and where each ends.
    made: Vec<u8>,
    ends: Vec<usize>,
}

impl Made {
    /// `rows`, which `held` is for.
    pub(super) fn new(of: Making, rows: Rows, held: Reservation) -> Made {
        Made {
            of,
            rows,
            next: 0,
            _held: held,
            is_short: false,
            made: Vec::new(),
            ends: Vec::new(),
        }
    }

    /// How many there are.
    pub(super) fn count(&self) -> usize {
        self.rows.len
    }

    /// Makes the next rows, at most `max`.
    fn make(&mut self, max: usize) -> Result<()> {
        if self.is_short {
            return Err(ExecError::unsupported(
                "a column that an index was not asked for",
            ));
        }
        self.made.clear();
        self.ends.clear();
        let Making {
            included,
            row,
            columns,
            kinds,
            ..
        } = &mut self.of;
        let end = self.rows.len.min(self.next.saturating_add(max));
        while self.next < end && self.made.len() < BYTES {
            let at = self.next;
            let key = self.rows.keys.ends.get(at);
            let key = key.and_then(|_| self.rows.keys.bytes_at(at));
            row.push_with(
                key.unwrap_or_default(),
                &[],
                &mut self.made,
                |beside, out| {
                    // As many as the statement reads.
                    let n = columns.iter().position(|c| *c == beside).unwrap_or(0);
                    included.put((beside, kinds[n]), (&self.rows.columns[n], at), out)
                },
            )?;
            self.ends.push(self.made.len());
            self.next += 1;
        }
        Ok(())
    }
}

impl RowCursor for Made {
    fn knows(&mut self, _: &TableRef, wanted: &[bool]) -> bool {
        let mut both = wanted.iter().zip(&self.of.wanted);
        self.is_short = !both.all(|(now, then)| *then || !now);
        !self.is_short
    }

    fn lends(&self) -> bool {
        true
    }

    fn next_row(&mut self) -> Result<Option<&[u8]>> {
        self.make(1)?;
        Ok(self.ends.first().map(|&end| &self.made[..end]))
    }

    fn rows<'a>(&'a mut self, max: usize, rows: &mut Vec<&'a [u8]>) -> Result<()> {
        if self.of.row.same().is_some() && !self.is_short {
            let count = max.min(self.rows.len - self.next);
            self.next += count;
            let row = self.of.row.same().unwrap_or_default();
            rows.extend(std::iter::repeat_n(row, count));
            return Ok(());
        }
        self.make(max)?;
        let mut from = 0;
        rows.extend(self.ends.iter().map(|&to| {
            let row = &self.made[from..to];
            from = to;
            row
        }));
        Ok(())
    }
}

#[cfg(test)]
mod tests;
