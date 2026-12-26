//! The pairs of rows with equal keys as a batch, and which of them the residual keeps.

use super::Join;
use crate::batch::{Batch, Column, Sel};
use crate::error::Result;
use crate::ops::basic::{filter_or_defer, reset};
use crate::ops::{Context, OUT_ROWS};
use crate::plan::JoinKind;

impl Join {
    /// The pairs in `pl`/`pr` as `out`'s rows, left columns then right,
    /// refilling `out`'s columns in place.
    pub(super) fn pairs(&mut self, out: &mut Batch) -> Result<()> {
        let srcs = self.probe.columns.iter().chain(&self.build.cols);
        let fits = out.columns.len() == self.probe.columns.len() + self.build.cols.len()
            && out
                .columns
                .iter()
                .zip(srcs.clone())
                .all(|(o, c)| o.ty == c.ty);
        if !fits {
            out.columns = srcs
                .clone()
                .map(|c| Column::with_capacity(c.ty, OUT_ROWS))
                .collect::<Result<_>>()?;
        }
        let w = self.probe.columns.len();
        for (n, (o, c)) in out.columns.iter_mut().zip(srcs).enumerate() {
            reset(o);
            let at = if n < w { &self.pl } else { &self.pr };
            o.extend_from(c, Sel::Some(at))?;
        }
        out.len = self.pl.len();
        // A selection's buffer is kept for the residual's next one.
        if let Some(s) = out.sel.take()
            && self.sel.capacity() == 0
        {
            self.sel = s;
        }
        Ok(())
    }

    /// Tests the residual on `out`'s rows, marks the kept pairs' left rows
    /// and leaves the kept rows as `out`'s selection.
    pub(super) fn keep(&mut self, out: &mut Batch, cx: &Context<'_>) -> Result<()> {
        if let Some(f) = &self.residual {
            filter_or_defer(
                f,
                out,
                out.live(),
                &cx.env,
                &mut self.sel,
                &mut self.pending,
            )?;
            self.dropped += (self.pl.len() - self.sel.len()) as u64;
            for &i in &self.sel {
                self.matched[self.pl[i as usize] as usize] = true;
            }
            if self.kind == JoinKind::Full {
                let kept = self.sel.iter().map(|&i| self.pr[i as usize]);
                self.met.these(kept);
            }
            let s = std::mem::take(&mut self.sel);
            self.sel = out.sel.replace(s).unwrap_or_default();
        } else {
            for &l in &self.pl {
                self.matched[l as usize] = true;
            }
            if self.kind == JoinKind::Full {
                self.met.these(self.pr.iter().copied());
            }
        }
        Ok(())
    }
}
