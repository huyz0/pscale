//! Rows of a `FETCH` that its client asks for a few at a time.

use std::collections::VecDeque;

use pscale_exec::batch::Batch;
use pscale_exec::memory::{MemoryBudget, Reservation};
use pscale_exec::scalar::Style;
use pscale_wire::{Format, Output};

use super::{ALL, Cursor, Fetching};
use crate::error::Result;
use crate::rows::Sender;
use crate::session::grow;

/// The rows of a `FETCH` whose client asks for some at a time: the cursor may go elsewhere in
/// between, or away (`FillPortalStore`).
pub(super) struct Taken {
    batches: VecDeque<Batch>,
    /// Rows of the first that were sent.
    at: usize,
    /// What they take of what the session may keep of cursors' rows.
    _held: Reservation,
    /// What their texts may take.
    budget: MemoryBudget,
}

impl Taken {
    /// Sends some more: how many, or none at the end.
    pub(super) fn send(
        &mut self,
        max: u64,
        (formats, style): (&[Format], &Style),
        sender: &mut Sender,
        out: &mut Output<'_>,
    ) -> Result<u64> {
        while self.batches.front().is_some_and(|b| b.rows() == self.at) {
            self.batches.pop_front();
            self.at = 0;
        }
        let Some(batch) = self.batches.front() else {
            return Ok(0);
        };
        let left = batch.rows() - self.at;
        let n = usize::try_from(max).map_or(left, |max| max.min(left));
        let rows = (self.at, n);
        sender.send(batch, rows, style, (formats, None), &self.budget, out)?;
        self.at += n;
        Ok(n as u64)
    }
}

impl Cursor {
    /// All that is left of the rows of `f`.
    pub(super) fn take(&mut self, f: &mut Fetching) -> Result<Taken> {
        let (mut batches, mut held) = (VecDeque::new(), self.kept.another());
        while f.left > 0 {
            let run = match f.back {
                true => self.back(f.left),
                false => self.forward(f.left)?,
            };
            let Some((i, from, n)) = run else { break };
            let batch = &self.batches[i].1;
            let mut rows: Vec<u32> = match &batch.sel {
                Some(sel) => sel[from..from + n].to_vec(),
                None => (from as u32..(from + n) as u32).collect(),
            };
            if f.back {
                rows.reverse();
            }
            let bytes: usize = batch.columns.iter().map(|c| c.gather_bytes(&rows)).sum();
            grow(&mut held, bytes + size_of::<Batch>())?;
            let columns = batch.columns.iter().map(|c| c.gather(&rows)).collect();
            batches.push_back(Batch::new(columns, n));
            f.left -= if f.left == ALL { 0 } else { n as u64 };
        }
        f.left = 0;
        Ok(Taken {
            batches,
            at: 0,
            _held: held,
            budget: self.budget.clone(),
        })
    }
}
