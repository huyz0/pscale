//! Where the last keys of a range begin, for a scan that goes backwards. It says nothing of what
//! the keys hold, so no snapshot matters and SSI need not know: the scan that follows tells it.

use std::sync::Arc;

use pscale_bucket::View as Files;
use pscale_sst::KeyRange;

use super::scan::bounds;
use super::{Engine, Memory};
use crate::{Step, TxnError, TxnId};

/// A key inside a range with some of memory's keys after it, none if there are fewer, and the
/// files that hold others.
pub type Tail = (Option<Vec<u8>>, Option<Arc<Files>>);

impl Engine {
    /// A key inside `range` such that memory, and what `id` wrote, have about `keys` keys from
    /// there to the range's end. [`Memory::Below`]: the files are not known yet.
    pub fn tail(
        &mut self,
        id: TxnId,
        range: &KeyRange,
        keys: usize,
    ) -> Result<Step<Memory<Tail>>, TxnError> {
        self.active(id)?.writes.put_in_order();
        Ok(Step::Done(self.tail_from(id, range, keys)))
    }

    /// [`Engine::tail`] beside other reads; none if it must be asked alone.
    pub fn shared_tail(&self, id: TxnId, range: &KeyRange, keys: usize) -> Option<Memory<Tail>> {
        if !self.is_untracked(id) || !self.txns[&id].writes.is_ordered() {
            return None;
        }
        Some(self.tail_from(id, range, keys))
    }

    fn tail_from(&self, id: TxnId, range: &KeyRange, keys: usize) -> Memory<Tail> {
        let (start, end) = bounds(range);
        let base = self
            .data
            .scan_base(start, end, pscale_clock::Timestamp::MAX);
        if let Some(base) = &base
            && base.files.is_none()
        {
            return Memory::Below(base.clone());
        }
        let own = self.txns[&id].writes.tail(start, end, keys);
        let held = self.data.over(start, end).iter();
        let held = held.filter_map(|b| b.parts.tail(start, end, keys)).max();
        let last = own.max(held).filter(|k| **k > *range.start);
        Memory::Has((last.map(<[u8]>::to_vec), base.and_then(|b| b.files)))
    }
}
