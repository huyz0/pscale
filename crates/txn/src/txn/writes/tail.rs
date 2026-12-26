//! The last keys written of a range.

use std::ops::Bound;

use super::WriteSet;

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
        let mut runs = self.in_runs((start, end), usize::MAX);
        let ordered = self
            .order
            .as_ref()
            .map(|o| o.range::<[u8], _>((start, end)));
        let mut ordered = ordered.into_iter().flatten().rev().peekable();
        let mut key = None;
        for _ in 0..back {
            let highest = runs.iter().filter_map(|r| Some(&*r.last()?.write.0)).max();
            key = highest.max(ordered.peek().map(|(k, _)| &***k));
            let key = key?;
            // One that was written again is in both.
            for r in &mut runs {
                if let [before @ .., last] = r
                    && *last.write.0 == *key
                {
                    *r = before;
                }
            }
            ordered.next_if(|(k, _)| ***k == *key);
        }
        key
    }
}
