//! `DISTINCT ON`: of sorted rows the first of each stretch that is equal in some columns
//! (`nodeUnique.c`). A batch is compared column by column with itself, one row further on; of the
//! rows given before, only the last one's columns are kept.

use std::sync::Arc;

use super::hash::{eq_at, eq_rows};
use super::{BoxedOp, Context, Operator};
use crate::batch::{Batch, Column};
use crate::error::Result;
use crate::expr::Expr;
use crate::memory::{MemoryBudget, Reservation};
use crate::types::Schema;

/// The first row of each stretch of equal ones.
pub(super) struct First {
    input: BoxedOp,
    on: Vec<usize>,
    /// The columns `on` of the last row seen; none before the first.
    last: Vec<Column>,
    held: Reservation,
    /// The live rows of a batch.
    rows: Vec<u32>,
    /// Of each live row but the first, whether it equals the one before it.
    equal: Vec<bool>,
}

impl First {
    /// The first rows of `input` in each stretch of equal columns `on`.
    pub(super) fn new(input: BoxedOp, on: Vec<usize>, budget: &MemoryBudget) -> First {
        First {
            input,
            on,
            last: Vec::new(),
            held: budget.reservation(),
            rows: Vec::new(),
            equal: Vec::new(),
        }
    }

    /// Whether row `i` of `batch` equals the last one of the batch before.
    fn goes_on(&self, batch: &Batch, i: usize) -> bool {
        let mut columns = self.last.iter().zip(&self.on);
        !self.last.is_empty() && columns.all(|(l, &c)| eq_at(l, 0, &batch.columns[c], i))
    }

    /// Keeps the columns of row `i`.
    fn keep(&mut self, batch: &Batch, i: u32) -> Result<()> {
        let columns = || self.on.iter().map(|&c| &batch.columns[c]);
        let bytes = columns().map(|c| c.gather_bytes(&[i])).sum();
        self.held.resize(bytes)?;
        self.last = columns().map(|c| c.gather(&[i])).collect();
        Ok(())
    }
}

impl Operator for First {
    fn schema(&self) -> &Arc<Schema> {
        self.input.schema()
    }

    fn rest(&mut self) {
        self.input.rest();
    }

    fn again(&mut self) -> bool {
        self.last.clear();
        self.input.again()
    }

    fn fields(&mut self, column: usize, names: Vec<Expr>) {
        // Whole documents are compared.
        if !self.on.contains(&column) {
            self.input.fields(column, names);
        }
    }

    fn next(&mut self, cx: &Context<'_>, out: &mut Batch) -> Result<bool> {
        if !self.input.next(cx, out)? {
            return Ok(false);
        }
        self.rows.clear();
        out.live().for_each(|i| self.rows.push(i as u32));
        let (Some(&start), Some(&end)) = (self.rows.first(), self.rows.last()) else {
            return Ok(true);
        };
        let goes_on = self.goes_on(out, start as usize);
        self.keep(out, end)?;
        self.equal.clear();
        self.equal.resize(self.rows.len() - 1, true);
        for &c in &self.on {
            let c = &out.columns[c];
            match c.validity {
                None => eq_rows(c, &self.rows, c, &self.rows[1..], &mut self.equal),
                Some(_) => {
                    let pairs = self.equal.iter_mut().zip(self.rows.windows(2));
                    pairs.for_each(|(e, p)| {
                        *e = *e && eq_at(c, p[0] as usize, c, p[1] as usize);
                    });
                }
            }
        }
        let mut equal = std::iter::once(&goes_on).chain(&self.equal);
        self.rows.retain(|_| equal.next() == Some(&false));
        let rows = std::mem::take(&mut self.rows);
        self.rows = out.sel.replace(rows).unwrap_or_default();
        Ok(true)
    }
}
