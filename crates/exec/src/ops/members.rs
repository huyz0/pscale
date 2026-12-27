//! The values of a subquery that reads nothing of the row around it, for `x IN (SELECT ..)` as a value
//! (Postgres's hashed `SubPlan`).

use super::agg::Distinct;
use super::query::Lazy;
use super::{build_shared, check};
use crate::batch::{Batch, Bitmap, Column, Sel, Values};
use crate::error::Result;
use crate::memory::Reservation;
use crate::plan::PhysicalPlan;
use crate::types::SqlType;

/// Each value once.
pub(super) struct Members {
    values: Distinct,
    /// Whether there was a row, and a null.
    any: bool,
    null: bool,
    held: Reservation,
    found: Vec<bool>,
}

impl Members {
    /// The values of `plan`'s one column.
    pub(super) fn new(lazy: &Lazy<'_>, plan: &PhysicalPlan) -> Result<Members> {
        let node = check(plan)?;
        let ty = node.schema[0].ty;
        let mut op = build_shared(plan, &node, lazy.budget, (lazy.shared, lazy.eyes()))?;
        let mut m = Members {
            values: Distinct::new(ty)?,
            any: false,
            null: false,
            held: lazy.budget.reservation(),
            found: Vec::new(),
        };
        let (cx, mut b) = (lazy.context(), Batch::empty());
        let (mut rows, mut kept, mut group) = (Vec::new(), Vec::new(), Vec::new());
        while op.next(&cx, &mut b)? {
            let c = &b.columns[0];
            rows.clear();
            b.live().for_each(|i| rows.push(i as u32));
            m.any |= !rows.is_empty();
            m.null |= rows.iter().any(|&i| !c.is_valid(i as usize));
            group.resize(b.len.max(group.len()), 0);
            let held = &mut m.held;
            let mut charge = |n| held.grow(n);
            (m.values).keep_new(u64::MAX, c, &rows, &group, &mut kept, &mut charge)?;
            m.held.resize(m.values.bytes())?;
        }
        Ok(m)
    }

    /// For each of `sel` of the `n` rows of `asked` whether it is one of them: null if it is null, or
    /// if it is none and one of them is null; false if there are none.
    pub(super) fn hold(&mut self, asked: &Column, n: usize, sel: Sel<'_>) -> Result<Column> {
        let mut out = Column::with_capacity(SqlType::BOOL, 0)?;
        let mut value = vec![0u8; n];
        let mut valid = Bitmap::all_set(n);
        if self.any {
            let mut rows = Vec::with_capacity(sel.len());
            sel.for_each(|i| rows.push(i as u32));
            self.values.find(asked, &rows, &mut self.found);
            for (&i, &found) in rows.iter().zip(&self.found) {
                value[i as usize] = u8::from(found);
                let known = asked.is_valid(i as usize) && (found || !self.null);
                valid.set(i as usize, known);
            }
        }
        out.values = Values::Bool(value);
        out.validity = (!valid.all()).then_some(valid);
        Ok(out)
    }
}
