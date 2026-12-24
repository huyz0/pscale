//! Where a file has nothing, so that neither it nor its filter is asked for each key.

use futures_util::future::FutureExt;

use super::{Blocks, Missing, Sought, Within};
use crate::block::{Block, BlockCursor};
use crate::bound::db_of;
use crate::entry::cmp_key;
use crate::error::{Error, Result};
use crate::reader::Sst;
use crate::source::Sections;

impl Sst<'_> {
    /// How many of the first of `keys`, which rise and are of one database, lie before the first entry
    /// at or after the first of them: the file tells nothing of those. It costs about one lookup, for
    /// all keys together, and no read: `None` if it needs one.
    pub fn gap<S: Sections>(&self, src: &S, keys: &[&[u8]]) -> Result<Option<usize>> {
        let (Some(first), Some(last)) = (keys.first(), keys.last()) else {
            return Ok(Some(0));
        };
        let db = db_of(first);
        if db != db_of(last) {
            return Err(Error::Internal("keys of several databases"));
        }
        let Some(row) = db.and_then(|db| self.meta.row(db)) else {
            return Ok(Some(keys.len()));
        };
        if row.has_tombstones() {
            return Ok(Some(0));
        }
        let Some(opened) = self.section_at_hand(src, row)? else {
            return Ok(None);
        };
        let sec = opened.view()?;
        if sec.entries() == 0 {
            return Ok(Some(keys.len()));
        }
        let region = opened.region()?;
        let sought = Sought {
            keys: &keys[..1],
            ends: &[],
            ts: u64::MAX,
        };
        let within = Within { row, sec, region };
        let found = self.blocks(src, &within, &[0], sought, usize::MAX, Missing::Leave);
        let found = found.now_or_never();
        let Blocks {
            parts, wants, cold, ..
        } = found.unwrap_or(Err(Error::Internal("a lookup at hand waits")))?;
        if !cold.is_empty() {
            return Ok(None);
        }
        let Some(want) = wants.first() else {
            // Behind its last entry.
            return Ok(Some(keys.len()));
        };
        let page = parts.pages[want.part as usize].as_ref();
        let page = page.ok_or(Error::Corrupt("no page"))?.as_ref();
        let block = Block::open(page)?;
        let mut c = BlockCursor::new();
        c.enter(page, Some(first))?;
        if !c.pass(block.entries(), first)? {
            return Err(Error::Corrupt("block and fence disagree"));
        }
        if cmp_key(c.key(), last).is_gt() {
            return Ok(Some(keys.len()));
        }
        let before = keys.partition_point(|k| cmp_key(k, c.key()).is_lt());
        Ok(Some(before))
    }
}
