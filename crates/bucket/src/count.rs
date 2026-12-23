//! About how many keys a bucket has in a range.

use std::ops::Bound;

use futures_util::future::try_join_all;
use pscale_sst::{Counted, KeyRange, Result};

use crate::view::{Chain, File};
use crate::{KEYS_PER_MARK, Memtable, Parts, View};

/// The bytes an entry is taken to have where none was counted.
const ENTRY: f64 = 128.0;

impl Memtable {
    /// About how many keys it has in a range, from its marks: with none at all, half of the few it has.
    fn marked(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> usize {
        let marks = self.marks(start, end).count();
        match self.versions() {
            few if few < KEYS_PER_MARK => few / 2,
            _ => marks * KEYS_PER_MARK,
        }
    }
}

impl Parts {
    /// About how many keys memory has in a range; a key that several parts have counts in each.
    pub fn count(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> usize {
        let frozen = self.frozen().iter().map(|f| f.table());
        let all = frozen.chain([self.active()]);
        all.map(|t| t.marked(start, end)).sum()
    }
}

impl View {
    /// About how many entries the files have in `range` ([`pscale_sst::Sst::count`]); a key that several files
    /// have counts in each. Of each chain the first and the last file that the range meets are
    /// asked, all at once; those between are taken to have entries as long as theirs.
    pub async fn count(&self, range: &KeyRange) -> Result<f64> {
        let each = self.chains().iter().map(|c| self.count_in(c, range));
        Ok(try_join_all(each).await?.into_iter().sum())
    }

    async fn count_in(&self, chain: &Chain, range: &KeyRange) -> Result<f64> {
        let meets = |f: &&File| !range.intersect(&f.extent).is_empty();
        let files: Vec<&File> = chain.files.iter().filter(meets).collect();
        let (edges, between) = match files.as_slice() {
            [first, between @ .., last] => (vec![*first, *last], between),
            few => (few.to_vec(), &[][..]),
        };
        let counted = edges.into_iter().map(|f| async move {
            let part = range.intersect(&f.extent);
            self.sst(f).count(&f.object, &part).await
        });
        let mut all = Counted::default();
        for c in try_join_all(counted).await? {
            all.entries += c.entries;
            all.bytes += c.bytes;
        }
        let between: u64 = between.iter().map(|f| self.sst(f).holds(range)).sum();
        let each = if all.entries > 0.0 {
            all.bytes / all.entries
        } else {
            ENTRY
        };
        Ok(all.entries + between as f64 / each.max(1.0))
    }
}
