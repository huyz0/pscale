//! Which left rows of a semi or anti join have a pair.

use super::Join;
use crate::batch::{Batch, Sel};
use crate::error::ExecError;
use crate::eval::qual;
use crate::ops::Context;

impl Join {
    /// Marks the left rows of the pairs in `b` that the residual keeps
    /// (semi, anti). If the residual raises, the pairs are retried one at
    /// a time in order, each row's skipped once it has a kept pair, so the
    /// error is raised only where Postgres, stopping a row at its first
    /// kept pair, would reach it.
    /// Returns the failing left row's position in `rows` and its error.
    pub(super) fn decide(&mut self, b: &Batch, cx: &Context<'_>) -> Option<(usize, ExecError)> {
        // Without one, no pair was made: a row's first match decided it.
        let f = self.residual.as_ref()?;
        if qual(f, b, b.live(), &cx.env, &mut self.sel).is_ok() {
            self.dropped += (b.rows() - self.sel.len()) as u64;
            for &j in &self.sel {
                self.matched[self.pl[j as usize] as usize] = true;
            }
            return None;
        }
        for j in 0..self.pl.len() {
            let l = self.pl[j] as usize;
            if self.matched[l] {
                continue;
            }
            if let Err(e) = qual(f, b, Sel::Some(&[j as u32]), &cx.env, &mut self.sel) {
                // `rows` is in order and holds `l`.
                return Some((self.rows.partition_point(|&r| (r as usize) < l), e));
            }
            if self.sel.is_empty() {
                self.dropped += 1;
            } else {
                self.matched[l] = true;
            }
        }
        None
    }
}
