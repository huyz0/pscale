//! Where the last blocks of a range begin, for a scan that goes backwards.

use crate::bound::db_of;
use crate::crypt::SectionKind;
use crate::error::Result;
use crate::index::PartitionView;
use crate::reader::{MAX_PARTITION, Sst};
use crate::source::Sections;
use crate::{KeyRange, SstMeta};

impl Sst<'_> {
    /// A key inside `range` with about `blocks` of this file's blocks from there to the range's
    /// end, fewer where an index partition begins; none if the range begins about there. Reads one
    /// index partition at most, unless it is in hand.
    pub async fn tail<S: Sections>(
        &self,
        src: &S,
        range: &KeyRange,
        blocks: usize,
    ) -> Result<Option<Vec<u8>>> {
        let meta: &SstMeta = self.meta;
        let range = range.intersect(&self.clip);
        let Some(row) = db_of(&range.start).and_then(|db| meta.row(db)) else {
            return Ok(None);
        };
        let opened = self.section(src, row).await?;
        let sec = opened.view()?;
        if sec.index_len() == 0 {
            return Ok(None);
        }
        let inside =
            |key: &[u8]| (range.contains(key) && key > &range.start[..]).then(|| key.to_vec());
        let end = match &range.end {
            Some(end) => sec.find_index(end, u64::MAX)?,
            None => None,
        };
        let at = end.unwrap_or(sec.index_len() - 1);
        let handle = sec.index(at)?.2;
        let page;
        let region = opened.region()?;
        let bytes = match &region {
            Some(r) => r.get(handle.offset)?,
            None => {
                page = self
                    .page(src, row, handle, SectionKind::Index, MAX_PARTITION)
                    .await?;
                page.as_ref()
            }
        };
        let view = PartitionView::open(bytes)?;
        // The fences before the range's end, each the last key of its block.
        let fences = match &range.end {
            Some(end) => view.find(end, u64::MAX)?.unwrap_or(view.len()),
            None => view.len(),
        };
        // From the end of the block before those wanted: that key and what follows it.
        if let Some(i) = fences.checked_sub(blocks.max(1) + 1) {
            return Ok(inside(view.fence(i)?.0));
        }
        // The partition before ends with the last key of its last block.
        let Some(before) = at.checked_sub(1) else {
            return Ok(None);
        };
        Ok(inside(sec.index(before)?.0))
    }
}
