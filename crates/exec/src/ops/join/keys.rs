//! The values of a join's keys.

use crate::batch::{Batch, Column, Sel};
use crate::error::Result;
use crate::eval::eval;
use crate::expr::Expr;
use crate::ops::Context;

/// A left key's values.
pub(super) enum KeyCol {
    /// The probe batch's column.
    Probe(usize),
    /// Computed over the probe batch.
    Owned(Column),
}

impl KeyCol {
    pub(super) fn of<'a>(&'a self, probe: &'a Batch) -> &'a Column {
        match self {
            KeyCol::Probe(i) => &probe.columns[*i],
            KeyCol::Owned(c) => c,
        }
    }
}

/// The key expressions' values over `sel` of `batch`, as full columns.
pub(super) fn key_columns(
    keys: &[Expr],
    batch: &Batch,
    sel: Sel<'_>,
    cx: &Context<'_>,
) -> Result<Vec<Column>> {
    keys.iter()
        .map(|e| eval(e, batch, sel, &cx.env)?.into_column(batch.len, sel, &cx.env))
        .collect()
}
