//! Rows made of index entries alone.

use pscale_catalog::covered::Covered;
use pscale_exec::Result;

use super::chunks::Chunks;

/// The bytes of rows made together, about: they stay in the processor's cache.
const BYTES: usize = 64 << 10;

/// Makes the rows of entries, some at a time, if the entries hold all that is read of them.
#[derive(Default)]
pub(super) struct Only {
    covered: Option<Covered>,
    /// The rows made last, and where each ends.
    rows: Vec<u8>,
    ends: Vec<usize>,
}

impl Only {
    pub(super) fn new(covered: Option<Covered>) -> Self {
        Only {
            covered,
            rows: Vec::new(),
            ends: Vec::new(),
        }
    }

    pub(super) fn covers(&self) -> bool {
        self.covered.is_some()
    }

    /// Whether nothing is read of any row: all are the same.
    fn is_same(&self) -> bool {
        self.covered.as_ref().and_then(Covered::same).is_some()
    }

    /// The same for other entries.
    pub(super) fn another(&self) -> Only {
        Only::new(self.covered.clone())
    }

    /// Makes those of the next entries, at most `max`, none only if there are no more.
    fn make(&mut self, entries: &mut Chunks, max: usize) -> Result<()> {
        self.rows.clear();
        self.ends.clear();
        let Some(covered) = &mut self.covered else {
            return Ok(());
        };
        while self.ends.len() < max && self.rows.len() < BYTES {
            let Some(i) = entries.advance()? else {
                break;
            };
            let (entry, value) = entries.chunk.row(i);
            covered.push(entry, value, &mut self.rows)?;
            self.ends.push(self.rows.len());
        }
        Ok(())
    }

    pub(super) fn next(&mut self, entries: &mut Chunks) -> Result<Option<&[u8]>> {
        self.make(entries, 1)?;
        Ok(self.ends.first().map(|end| &self.rows[..*end]))
    }

    /// Adds the rows of the next entries, at most `max`.
    pub(super) fn lend<'a>(
        &'a mut self,
        entries: &mut Chunks,
        max: usize,
        out: &mut Vec<&'a [u8]>,
    ) -> Result<()> {
        if self.is_same() {
            let count = entries.pass(max)?;
            let row = self.covered.as_ref().and_then(Covered::same);
            let row = row.unwrap_or_default();
            out.extend(std::iter::repeat_n(row, count));
            return Ok(());
        }
        self.make(entries, max)?;
        let mut from = 0;
        out.extend(self.ends.iter().map(|&to| {
            let row = &self.rows[from..to];
            from = to;
            row
        }));
        Ok(())
    }
}
