//! The buckets that a range of keys meets.

use std::ops::{Bound, RangeInclusive};

use super::{Bucket, Data};

impl Data {
    /// The buckets a range meets.
    pub(in crate::engine) fn over(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> &[Bucket] {
        &self.list[self.which(start, end)]
    }

    /// Has the buckets where a range is long note what is committed from now on, for the look at `COMMIT`.
    pub(in crate::engine) fn watch(&mut self, start: Bound<&[u8]>, end: Bound<&[u8]>) {
        let which = self.which(start, end);
        let long = |b: &&mut Bucket| b.parts.is_long(start, end);
        (self.list[which].iter_mut().filter(long)).for_each(|b| b.parts.watch());
    }

    #[inline]
    fn which(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> RangeInclusive<usize> {
        let first = match start {
            Bound::Included(k) | Bound::Excluded(k) => self.index(k),
            Bound::Unbounded => 0,
        };
        let last = match end {
            Bound::Included(k) => self.index(k),
            Bound::Excluded(k) => self.list[1..].partition_point(|b| b.start[..] < *k),
            Bound::Unbounded => self.list.len() - 1,
        };
        first..=last.max(first)
    }

    /// The buckets of database `db`.
    pub(in crate::engine) fn of_db(&self, db: u64) -> &[Bucket] {
        let end = db.checked_add(1).map(u64::to_be_bytes);
        let end = end
            .as_ref()
            .map_or(Bound::Unbounded, |e| Bound::Excluded(&e[..]));
        self.over(Bound::Included(&db.to_be_bytes()), end)
    }

    /// Whether a range meets one bucket only.
    pub(in crate::engine) fn is_one(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> bool {
        self.over(start, end).len() == 1
    }
}
