//! A scan by an index that finds so many rows that it reads the whole table instead.

use super::{Access, Rows, Scan};
use crate::error::Result;
use crate::expr::Expr;
use crate::ops::{Context, OUT_ROWS, RowCursor};
use crate::plan::range_tests;

impl Scan {
    /// The rows of `cursor`, which gave none yet, or those of the whole table if that is less work and
    /// more than a few are wanted; which of the two. It is never less work if the index has all that is
    /// read of the rows: they are not looked up then.
    pub(super) fn unless_broad(
        &self,
        mut cursor: Box<dyn RowCursor + Send>,
        covered: bool,
        cx: &Context<'_>,
    ) -> Result<(Rows, bool)> {
        let broad = !covered && self.most == OUT_ROWS && cursor.is_broad()?;
        if broad {
            cursor = cx.source.scan(&self.table)?;
        }
        Ok((self.begun(cursor, false)?, broad))
    }

    /// The rows that an index finds. If their order is `free` they may be read from the whole table: then
    /// the filter tests what the index stood for too, and that first, as it kept the rest from
    /// failing on other rows.
    pub(super) fn found(
        &mut self,
        mut cursor: Box<dyn RowCursor + Send>,
        backward: bool,
        free: bool,
        cx: &Context<'_>,
    ) -> Result<Rows> {
        let covered = match &self.access {
            Access::Range { index, .. } | Access::Probe { index, .. } => {
                cursor.covers(&self.table, index, &self.wanted)
            }
            Access::All | Access::Key(_) => false,
        };
        if !free {
            return self.begun(cursor, backward);
        }
        let (rows, broad) = self.unless_broad(cursor, covered, cx)?;
        if broad {
            let mut tests = self.access.tests(&self.table);
            match self.filter.take() {
                Some(Expr::And(v)) => tests.extend(v),
                e => tests.extend(e),
            }
            self.filter = Some(Expr::And(tests));
            self.reads_of_filter();
        }
        Ok(rows)
    }

    /// Notes the columns that the filter reads.
    pub(super) fn reads_of_filter(&mut self) {
        if let Some(f) = &self.filter {
            f.visit(&mut |x| {
                if let Expr::Column(i) = x {
                    self.wanted[*i] = true;
                    self.tested[*i] = true;
                }
            });
        }
    }
}

impl Access {
    /// What it tests of the rows of `table`.
    fn tests(&self, table: &crate::plan::TableRef) -> Vec<Expr> {
        match self {
            Access::Range {
                index,
                lo,
                hi,
                not_null,
                ..
            } => range_tests((table, index), (lo.as_ref(), hi.as_ref()), *not_null),
            Access::Probe { index, key, .. } => {
                let parts = index.columns.iter().zip(key);
                parts.map(|(c, part)| part.test(table, *c)).collect()
            }
            Access::All | Access::Key(_) => Vec::new(),
        }
    }
}
