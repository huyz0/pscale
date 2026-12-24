//! A cursor's way to the first entry of a range.

use super::BlockCursor;
use crate::block::{Block, Search};
use crate::entry::cmp_key;
use crate::error::Result;
use crate::heads::common_prefix;

impl BlockCursor {
    /// Moves to before the first entry of the block in `page`, or, given `from`, to before an entry
    /// that few entries lie between and the first at or after it: those before are passed over
    /// unread. Returns how long the block's [`entries`](crate::block::Block::entries) are, which
    /// are the start of the page.
    pub fn enter(&mut self, page: &[u8], from: Option<&[u8]>) -> Result<usize> {
        let block = Block::open(page)?;
        self.reset();
        if let Some(from) = from {
            self.next = block.start_for(from, u64::MAX)?;
        } else {
            block.prefetch_all();
        }
        Ok(block.entries().len())
    }

    /// [`BlockCursor::enter`] of `block` where a finished search ended.
    #[inline]
    pub(crate) fn enter_at(&mut self, block: &Block<'_>, s: Search) {
        self.reset();
        self.next = block.start_of(s);
    }

    /// Moves to the next entry whose key is at or after `from`; false if the block ends before it.
    #[inline]
    pub(crate) fn pass(&mut self, entries: &[u8], from: &[u8]) -> Result<bool> {
        // How much of `from` the last key begins with, as in [`BlockCursor::run`].
        let mut agree = 0;
        while let Some(shared) = self.step(entries)? {
            if shared > agree {
                continue;
            }
            let (key, rest) = (&self.key()[shared..], &from[shared..]);
            let same = common_prefix(key, rest);
            if cmp_key(&key[same..], &rest[same..]).is_ge() {
                return Ok(true);
            }
            agree = shared + same;
        }
        Ok(false)
    }
}
