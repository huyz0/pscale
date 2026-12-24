//! The rows a recursion has given, so that `UNION` gives each once.

use std::sync::Arc;

use super::groups::{Groups, Shape};
use crate::batch::Batch;
use crate::error::Result;
use crate::expr::Expr;
use crate::memory::MemoryBudget;
use crate::ops::Context;
use crate::types::Schema;

/// See the module documentation.
pub(in crate::ops) struct Seen {
    groups: Groups,
    /// Whether there was a row: all rows without columns are equal.
    any: bool,
}

impl Seen {
    /// None yet, of rows with these columns.
    pub(in crate::ops) fn new(schema: &Arc<Schema>, budget: &MemoryBudget) -> Result<Seen> {
        let shape = Shape {
            group_by: (0..schema.len()).map(Expr::Column).collect(),
            aggs: Vec::new(),
            input: Arc::clone(schema),
            schema: Arc::clone(schema),
            hash_mask: u64::MAX,
        };
        Ok(Seen {
            groups: Groups::new(&Arc::new(shape), budget)?,
            any: false,
        })
    }

    /// Leaves in `b` the rows that were not there before, once each.
    pub(in crate::ops) fn keep_new(&mut self, b: &mut Batch, cx: &Context<'_>) -> Result<()> {
        if b.rows() == 0 {
            return Ok(());
        }
        if b.columns.is_empty() {
            b.sel = None;
            b.len = usize::from(!std::mem::replace(&mut self.any, true));
            return Ok(());
        }
        self.groups.take(b, cx)?;
        let mut sel = b.sel.take().unwrap_or_default();
        let new = &self.groups.new_rows;
        if new.len() < b.len {
            sel.clear();
            sel.extend(new);
            b.sel = Some(sel);
        }
        Ok(())
    }
}
