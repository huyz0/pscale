//! Ways to hand the rows of a scan to the executor.

use std::sync::Arc;

use pscale_exec::Result;
use pscale_exec::ops::RowCursor;

use super::Cursor;
use super::chunks::Chunks;
use crate::written::Written;

/// Every row of a table, or a range of its primary key.
pub(super) struct Rows(Chunks);

impl Rows {
    pub(super) fn of(chunks: Chunks) -> Self {
        Rows(chunks.keyless())
    }
}

impl RowCursor for Rows {
    fn next_row(&mut self) -> Result<Option<&[u8]>> {
        Ok(self.0.advance()?.map(|i| self.0.chunk.row(i).1))
    }

    fn lends(&self) -> bool {
        self.0.lends()
    }

    fn rows<'a>(&'a mut self, max: usize, rows: &mut Vec<&'a [u8]>) -> Result<()> {
        self.0.lend(max, rows)
    }

    fn rest(&mut self) {
        self.0.pause();
    }

    fn turn(&mut self) -> Result<()> {
        self.0.turn();
        Ok(())
    }

    fn expect(&mut self, rows: usize) {
        self.0.expect(rows);
    }

    fn split(&mut self) -> Result<Vec<Cursor>> {
        let parts = self.0.split()?;
        Ok(parts
            .into_iter()
            .map(|c| Box::new(Rows::of(c)) as Cursor)
            .collect())
    }
}

/// No rows.
pub(super) struct Nothing;

impl RowCursor for Nothing {
    fn next_row(&mut self) -> Result<Option<&[u8]>> {
        Ok(None)
    }

    fn turn(&mut self) -> Result<()> {
        Ok(())
    }
}

/// Rows in memory.
pub(super) struct Kept {
    pub(super) rows: Arc<Written>,
    pub(super) which: std::ops::Range<usize>,
}

impl RowCursor for Kept {
    fn next_row(&mut self) -> Result<Option<&[u8]>> {
        let next = self.which.next().and_then(|i| self.rows.get(i));
        Ok(next.map(Vec::as_slice))
    }
}
