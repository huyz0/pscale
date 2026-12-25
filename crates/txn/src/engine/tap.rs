//! What an index over the rows needs of the engine (decision OQ-78): the commits as they are applied,
//! and to know that a snapshot has all of its own.

use std::ops::ControlFlow;

use pscale_bucket::{Tap, Untapped};
use pscale_sst::KeyRange;

use super::scan::bounds;
use super::{Engine, View};
use crate::{Sought, Step, TxnError, TxnId};

impl Engine {
    /// A tap on the keys of `range`, which lie in one bucket, for whoever has all that its files hold
    /// up to the freeze at `after`; 0 without files. Refused unless that is the manifest shown now, and
    /// while this node lacks commits it could not read.
    pub fn tap(&mut self, range: KeyRange, after: u64, limit: usize) -> Result<Tap, Untapped> {
        let b = self.data.of_mut(&range.start);
        if b.is_unknown() || after != b.files().map_or(0, |f| f.manifest().freeze_index) {
            return Err(Untapped::TooLate);
        }
        if b.parked.is_some() {
            return Err(Untapped::Skipped);
        }
        b.parts.tap(range, after, limit)
    }

    /// Copies some of memory for `tap`; whether that was the last of it ([`pscale_bucket::Parts::copy`]).
    pub fn copy(&self, tap: &mut Tap) -> bool {
        self.data.of(&tap.range().start).parts.copy(tap)
    }

    /// `id` is about to read an index over the rows of `range` as `view` sees them: waits for each commit
    /// on its way there that `view` is to see, and tells SSI, as a scan of the range does, which with
    /// `sought` is of the rows that this finds. Every one that `view` sees is then applied.
    pub fn read_index(
        &mut self,
        id: TxnId,
        view: View,
        range: &KeyRange,
        sought: Option<&Sought>,
    ) -> Result<Step<()>, TxnError> {
        self.active(id)?;
        let (start, end) = bounds(range);
        if let Some(w) = self.committing_in(id, start, end, view.ts) {
            return Ok(self.wait_for_commit(id, w));
        }
        self.note_range(id, view, (start, end), sought)?;
        Ok(Step::Done(()))
    }

    /// Calls `visit` with what `id` itself wrote to the keys of `range`, as far as `view` sees it, until it
    /// breaks: each key once, in order, with its value or none if it deleted the row.
    pub fn own_writes(
        &mut self,
        id: TxnId,
        view: View,
        range: &KeyRange,
        mut visit: impl FnMut(&[u8], Option<&[u8]>) -> ControlFlow<()>,
    ) -> Result<(), TxnError> {
        let writes = &mut self.active(id)?.writes;
        writes.put_in_order();
        let (start, end) = bounds(range);
        // Whether it breaks is all the same to the caller, who knows.
        let _ = writes
            .range(start, end, view.mark)
            .try_for_each(|(key, value)| visit(key, value));
        Ok(())
    }
}
