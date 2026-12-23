//! The last keys written of a range.

use std::ops::Bound;

use super::{WriteSet, is_after, is_before};

impl WriteSet {
    /// The key with `keys` written keys of the range from it on, about; none if it has fewer. The
    /// writes must be in order.
    pub(crate) fn tail(
        &self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        keys: usize,
    ) -> Option<&[u8]> {
        debug_assert!(self.is_ordered(), "nobody put the writes in order");
        let back = keys.max(1);
        let (start, end) = crate::engine::bounds_or_empty(start, end);
        if let Some(order) = &self.order {
            let mut range = order.range::<[u8], _>((start, end));
            return range.nth_back(back - 1).map(|(k, _)| &**k);
        }
        let from = self.log.partition_point(|l| is_before(&l.write.0, start));
        let to = self.log.partition_point(|l| !is_after(&l.write.0, end));
        let at = to.checked_sub(back).filter(|at| *at >= from)?;
        Some(&self.log[at].write.0)
    }
}
