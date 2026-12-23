//! Where the last keys of a range begin: a scan that goes backwards reads the range from there
//! forward, and hands its rows out from the last to the first.

use std::ops::Bound;

use futures_util::future::try_join_all;
use pscale_sst::{KeyRange, Result};

use crate::{Parts, View};

/// Rows of a block, about, as a tail counts them.
const BLOCK_ROWS: usize = 128;

impl Parts {
    /// The last of its parts' [`Memtable::tail`](crate::Memtable::tail).
    pub fn tail(&self, start: Bound<&[u8]>, end: Bound<&[u8]>, keys: usize) -> Option<&[u8]> {
        let frozen = self.frozen().iter().map(|f| f.table());
        let all = frozen.chain([self.active()]);
        all.filter_map(|t| t.tail(start, end, keys)).max()
    }
}

impl View {
    /// A key inside `range` with about `keys` keys of the files from there to the range's end, or
    /// a block of them; none if there is nothing before that. One index partition of each
    /// chain of files is read, unless it is in hand.
    pub async fn tail(&self, range: &KeyRange, keys: usize) -> Result<Option<Vec<u8>>> {
        let blocks = keys.div_ceil(BLOCK_ROWS);
        let last = self.chains.iter().filter_map(|c| {
            let mut files = c.files.iter().rev();
            files.find(|f| !range.intersect(&f.extent).is_empty())
        });
        let each = last.map(|f| async move {
            let part = range.intersect(&f.extent);
            let found = self.sst(f).tail(&f.object, &part, blocks).await?;
            // The files before it end where it starts.
            Ok(found.or_else(|| (part.start > range.start).then_some(part.start)))
        });
        Ok(try_join_all(each).await?.into_iter().flatten().max())
    }
}
