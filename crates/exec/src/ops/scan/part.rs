//! A scan of a divided table that needs one of its partitions only.

use std::sync::Arc;

use super::{Access, Scan};
use crate::error::Result;
use crate::expr::Expr;
use crate::ops::Context;
use crate::plan::{IndexRef, Pins, TableRef};
use crate::scalar::eval::eval_row;
use crate::types::Datum;

/// What a scan was planned with: the table, and those of its indexes that the scan goes by.
pub(super) type Whole = (Arc<TableRef>, Vec<IndexRef>);

impl Scan {
    /// The indexes that it goes by.
    fn indexes(&mut self) -> Vec<&mut IndexRef> {
        let mut indexes = Vec::with_capacity(2);
        match &mut self.access {
            Access::Range { index, .. } | Access::Probe { index, .. } => indexes.push(index),
            Access::All | Access::Key(_) => {}
        }
        indexes.extend(self.index.iter_mut().map(|(i, ..)| i));
        indexes
    }

    /// Is of the whole table again: the values that told the partition may be others when it runs again.
    pub(super) fn leave_part(&mut self) {
        if let Some((table, planned)) = self.whole.take() {
            self.table = table;
            self.indexes()
                .into_iter()
                .zip(planned)
                .for_each(|(i, planned)| *i = planned);
        }
    }

    /// Reads the partition that has all its rows, if the filter and the ends of its range tell which.
    pub(super) fn find_part(&mut self, cx: &Context<'_>) -> Result<()> {
        // What fails is left to those who ask for it: the filter may see no row.
        let value = |e: &Expr| -> Option<Datum> {
            let mut of_row = e.is_volatile();
            e.visit(&mut |e| of_row |= matches!(e, Expr::Column(_) | Expr::Subplan { .. }));
            (!of_row).then(|| eval_row(e, &[], &cx.env).ok()).flatten()
        };
        let mut own: Vec<IndexRef> = self.indexes().iter().map(|i| (**i).clone()).collect();
        let mut pins = Pins::default();
        match &self.access {
            Access::Range { index, lo, hi, .. } => {
                pins.of_range(index, (lo.as_ref(), hi.as_ref()));
            }
            Access::Probe { index, key, .. } => pins.of_keys(index, key),
            Access::All | Access::Key(_) => {}
        }
        if let Some(f) = &self.filter {
            pins.of_filter(f);
        }
        let table = Arc::clone(&self.table);
        let held = |columns: &[usize]| pins.of(columns, &value);
        let mut indexes: Vec<_> = own.iter_mut().collect();
        if let Some(part) = cx.source.part(&table, &held, &mut indexes)? {
            self.table = Arc::new(part);
            let planned = self.indexes().into_iter().zip(&mut own);
            planned.for_each(|(planned, own)| std::mem::swap(planned, own));
            self.whole = Some((table, own));
        }
        Ok(())
    }
}
