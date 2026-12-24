//! About how many entries a range has, from the index alone.

use futures_util::future::try_join_all;

use crate::KeyRange;
use crate::bound::db_of;
use crate::crypt::SectionKind;
use crate::error::Result;
use crate::index::PartitionView;
use crate::meta::DbRow;
use crate::reader::{MAX_PARTITION, Sst};
use crate::source::Sections;

/// About what a file has of a range.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Counted {
    /// Its entries; each version of a key is one.
    pub entries: f64,
    /// The bytes they take in the file.
    pub bytes: f64,
}

/// How many of the blocks that a range has in a partition are looked at, or up to twice as many: those
/// of one table are much alike, and a query asks before it reads anything.
const LOOKED_AT: usize = 16;

/// The blocks that a range meets of the index partitions it begins and ends in.
#[derive(Default)]
struct Met {
    /// One that the range begins or ends in counts half.
    inside: Counted,
    whole: Counted,
    blocks: usize,
    /// All the blocks of those partitions, and how many partitions they are.
    all: usize,
    partitions: usize,
}

impl Met {
    fn add(&mut self, partition: &[u8], range: &KeyRange, row: &DbRow) -> Result<()> {
        let view = PartitionView::open(partition)?;
        self.all += view.len();
        self.partitions += 1;
        let first = view.find(&range.start, u64::MAX)?.unwrap_or(view.len());
        let end = range.end.as_deref();
        // The block that the range ends in.
        let ends = end.map_or(Ok(None), |end| view.find(end, u64::MAX))?;
        let to = ends.map_or(view.len(), |i| i + 1);
        let each = (to.saturating_sub(first) / LOOKED_AT).max(1);
        let mut i = first;
        while i < to {
            let block = view.block(i, row.data_start, row.data_end)?;
            let edges = [i == first, ends == Some(i)];
            // It stands for those up to the next one looked at.
            let next = match edges {
                [false, false] => (i + each).min(to - usize::from(ends.is_some())),
                _ => i + 1,
            };
            let blocks = (next - i) as f64;
            // The first block of a partition may begin before the range too, which its fence does
            // not tell: a block more or less.
            let part = edges.iter().filter(|edge| **edge).count();
            let part = 0.5f64.powi(part as i32);
            let entries = blocks * f64::from(block.entries);
            let bytes = blocks * f64::from(block.handle.len);
            self.whole.entries += entries;
            self.whole.bytes += bytes;
            self.inside.entries += part * entries;
            self.inside.bytes += part * bytes;
            self.blocks += next - i;
            i = next;
        }
        Ok(())
    }

    /// With `between` partitions, none of which was read, taken to be like those that were.
    fn with(self, between: usize) -> Counted {
        let blocks = between as f64 * self.all as f64 / self.partitions.max(1) as f64;
        let each = blocks / self.blocks.max(1) as f64;
        Counted {
            entries: self.inside.entries + each * self.whole.entries,
            bytes: self.inside.bytes + each * self.whole.bytes,
        }
    }
}

impl Sst<'_> {
    /// About how many entries this file has in `range`, to a block at each end, and to how alike its
    /// parts are where it is long. Reads the database's section and the index partitions that
    /// the range begins and ends in, those that are not in hand, at once.
    pub async fn count<S: Sections>(&self, src: &S, range: &KeyRange) -> Result<Counted> {
        let range = range.intersect(&self.clip);
        let Some(row) = db_of(&range.start).and_then(|db| self.meta.row(db)) else {
            return Ok(Counted::default());
        };
        let opened = self.section(src, row).await?;
        let sec = opened.view()?;
        let Some(first) = sec.find_index(&range.start, u64::MAX)? else {
            return Ok(Counted::default());
        };
        let end = range.end.as_deref();
        let end = end.map_or(Ok(None), |e| sec.find_index(e, u64::MAX))?;
        let last = end.unwrap_or(sec.index_len() - 1);
        let mut met = Met::default();
        let mut parts = vec![sec.index(first)?.2];
        if last > first {
            parts.push(sec.index(last)?.2);
        }
        if let Some(region) = opened.region()? {
            for h in parts {
                met.add(region.get(h.offset)?, &range, row)?;
            }
        } else {
            let read = |h| self.page(src, row, h, SectionKind::Index, MAX_PARTITION);
            for page in try_join_all(parts.into_iter().map(read)).await? {
                met.add(page.as_ref(), &range, row)?;
            }
        }
        Ok(met.with((last - first).saturating_sub(1)))
    }
}
