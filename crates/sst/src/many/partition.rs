//! The index partitions of many keys. Most are in that of the key before.

use crate::entry::{cmp_entry, cmp_key};
use crate::error::Result;
use crate::section::SectionView;

/// [`SectionView::find_index`] of one key after the other.
#[derive(Default)]
pub(super) struct Partition<'a> {
    last: Option<Found<'a>>,
}

struct Found<'a> {
    key: &'a [u8],
    at: usize,
    fence: (&'a [u8], u64),
}

impl<'a> Partition<'a> {
    #[inline]
    pub(super) fn find(
        &mut self,
        sec: &SectionView<'a>,
        key: &'a [u8],
        ts: u64,
    ) -> Result<Option<usize>> {
        if let Some(last) = &self.last
            && cmp_key(last.key, key).is_le()
            && cmp_entry(last.fence.0, last.fence.1, key, ts).is_ge()
        {
            return Ok(Some(last.at));
        }
        let Some(at) = sec.find_index(key, ts)? else {
            return Ok(None);
        };
        let (fence, fence_ts, _) = sec.index(at)?;
        self.last = Some(Found {
            key,
            at,
            fence: (fence, fence_ts),
        });
        Ok(Some(at))
    }
}
