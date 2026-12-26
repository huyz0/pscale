//! A join's right side: read whole, its rows chained by hash.

use std::sync::Arc;

use super::keys::key_columns;
use super::{Join, slots};
use crate::batch::{BATCH_ROWS, Batch, Column, Sel};
use crate::error::Result;
use crate::memory::Reservation;
use crate::ops::crew::{Shared, Watch};
use crate::ops::{BoxedOp, Context};
use crate::plan::JoinKind;
use crate::types::Datum;

/// The right side, read whole.
#[derive(Default)]
pub(super) struct Build {
    /// Its memory.
    pub(super) held: Option<Reservation>,
    /// Key columns, one per key.
    pub(super) keys: Vec<Column>,
    /// Every right column, plus one null row, plus the rows with a null key that a full join
    /// gives all the same.
    pub(super) cols: Vec<Column>,
    /// The rows of each hash slot's chain, contiguous: slot `s`'s chain
    /// is `order[starts[s]..starts[s + 1]]`, newest row first, and
    /// `hashes` holds each position's row's hash. A chain is walked by
    /// position, so the walk reads memory in order instead of following
    /// links.
    pub(super) starts: Vec<u32>,
    pub(super) order: Vec<u32>,
    pub(super) hashes: Vec<u64>,
    pub(super) rows: usize,
    /// Whether a row was left out for a null key.
    pub(super) null: bool,
}

impl Join {
    /// Lets other threads help to put a large right side into its slots.
    pub(crate) fn with_helpers(mut self, shared: Option<&Arc<Shared>>) -> Join {
        self.shared = shared.cloned();
        self
    }

    /// Says that it is part of a step of a recursion, if `repeats`, and then whether its right side
    /// is the same in each step.
    pub(crate) fn repeating(mut self, repeats: Option<bool>) -> Join {
        self.repeats = repeats;
        self
    }

    /// Cuts every hash to `mask`'s bits, so that tests make chains collide.
    #[cfg(test)]
    pub(crate) fn with_hash_mask(mut self, mask: u64) -> Join {
        self.hash_mask = mask;
        self
    }

    /// Reads the right side into `build` and chains it: `all` its rows, or those asked for.
    pub(super) fn build(&mut self, mut right: BoxedOp, all: bool, cx: &Context<'_>) -> Result<()> {
        let mut b = Build::default();
        let r = b.held.insert(self.budget.reservation());
        let schema = Arc::clone(right.schema());
        let none = || -> Result<Vec<Column>> {
            let each = schema.iter().map(|f| Column::with_capacity(f.ty, 0));
            each.collect()
        };
        b.cols = none()?;
        // A full join's rows with a null key, which have no pair.
        let full = self.kind == JoinKind::Full;
        let (mut left_out, mut apart) = (Vec::new(), if full { none()? } else { Vec::new() });
        // Their memory until they are put behind the others.
        let mut spare = self.budget.reservation();
        let mut alone = 0;
        let mut batch = Batch::empty();
        let mut kept = Vec::new();
        let mut watch = Watch::default();
        while right.next(cx, &mut batch)? {
            let sel = batch.live();
            if sel.is_empty() {
                continue;
            }
            let keys = key_columns(&self.right_keys, &batch, sel, cx)?;
            kept.clear();
            sel.for_each(|i| {
                if keys.iter().all(|k| k.is_valid(i)) {
                    kept.push(i as u32);
                }
            });
            b.null |= kept.len() < sel.len();
            if full && kept.len() < sel.len() {
                left_out.clear();
                sel.for_each(|i| {
                    if keys.iter().any(|k| !k.is_valid(i)) {
                        left_out.push(i as u32);
                    }
                });
                let at = Sel::Some(&left_out);
                for (k, c) in apart.iter_mut().zip(&batch.columns) {
                    k.reserve_for(c, at, |n| spare.grow(n))?;
                    k.extend_from(c, at)?;
                }
                alone += left_out.len();
            }
            if kept.is_empty() {
                continue;
            }
            if b.keys.is_empty() {
                b.keys = keys
                    .iter()
                    .map(|k| Column::with_capacity(k.ty, 0))
                    .collect::<Result<_>>()?;
            }
            let at = Sel::Some(&kept);
            for (k, c) in b.keys.iter_mut().zip(&keys) {
                k.reserve_for(c, at, |n| r.grow(n))?;
                k.extend_from(c, at)?;
            }
            for (k, c) in b.cols.iter_mut().zip(&batch.columns) {
                k.reserve_for(c, at, |n| r.grow(n))?;
                k.extend_from(c, at)?;
            }
            b.rows += kept.len();
            if let Some(s) = self.shared.as_ref().filter(|_| b.rows > slots::CHUNK) {
                watch.calm(&s.helpers);
            }
        }
        let n = b.rows;
        for c in &mut b.cols {
            c.push(&Datum::Null)?;
        }
        if alone > 0 {
            for (k, c) in b.cols.iter_mut().zip(&apart) {
                k.reserve_for(c, Sel::All(alone), |n| r.grow(n))?;
                k.extend_from(c, Sel::All(alone))?;
            }
        }
        drop((apart, spare));
        if full {
            r.grow(n)?;
            self.met.start(n, alone);
        }
        let slots = if self.right_keys.is_empty() {
            0
        } else {
            (2 * n).next_power_of_two().max(16)
        };
        if slots > 0 {
            r.grow((slots + 1) * 4 + n * 12 + BATCH_ROWS * 12)?;
            let long = |s: &&Arc<Shared>| slots::wanted(n, &s.helpers);
            let more = n * slots::BYTES_PER_ROW;
            let mut work = self.budget.reservation();
            match self.shared.as_ref().filter(long) {
                Some(shared) if work.grow(more).is_ok() => {
                    let how = (slots, self.hash_mask, slots::CHUNK);
                    b.slot_helped(how, shared, &mut watch, cx)?;
                }
                _ => b.slot(slots, self.hash_mask),
            }
        }
        self.build = Arc::new(b);
        if self.repeats.is_some_and(|same| !(same && all)) {
            self.kept = Some(right);
        }
        Ok(())
    }
}
