//! Opening an SST and point reads ([SST format](../../../docs/design/sst-format.md) §7,
//! decision OQ-48). Given `SstMeta`, a point read is two reads for a small database (its
//! metadata region, then the block) and three for a large one (filter, index partition, block).
//! Every section comes through [`Sections`], decoded once per miss.

use crate::block::{Hint, prefetch_table};
use crate::bound::db_of;
use crate::crypt::{Keyring, SectionKind};
use crate::decode::{database_decoder, raw, region_decoder, section_decoder};
use crate::entry::{KeyRange, MAX_KEY, MAX_VALUE};
use crate::error::{Error, Result};
use crate::index::{Handle, PartitionView};
use crate::lookup::{Entry, Lookup, entry_in, newest};
use crate::meta::{self, DbRow, FOOTER_LEN, MAX_TOP_INDEX, OPEN_SUFFIX, SstMeta};
use crate::region::RegionView;
use crate::ribbon::{self, Filter};
use crate::section::SectionView;
use crate::source::Sections;
use futures_util::future::try_join_all;

/// The largest data block payload a reader accepts: one maximal entry.
pub const MAX_BLOCK: usize = MAX_VALUE + MAX_KEY + 64 * 1024;
/// The largest index or filter partition a reader accepts.
pub const MAX_PARTITION: usize = 4 * 1024 * 1024;

/// Opens SST `sst_id` from the object alone: one suffix read, two if the directory is larger
/// than the suffix. The directory's MAC is checked, and so is that it names `sst_id` (another
/// SST of the bucket put in its place is refused). Large databases' extras are not in the
/// object's directory; their sections are read when first touched.
pub async fn open<S: Sections>(src: &S, keys: &dyn Keyring, sst_id: u128) -> Result<SstMeta> {
    let tail = src.read_suffix(OPEN_SUFFIX).await?;
    if tail.len() < FOOTER_LEN {
        return Err(Error::Corrupt("object shorter than a footer"));
    }
    let (dir, object_len) = meta::parse_footer(&tail[tail.len() - FOOTER_LEN..])?;
    if dir.len as usize > MAX_TOP_INDEX {
        return Err(Error::TooLarge("directory"));
    }
    let tail_start = object_len.saturating_sub(tail.len() as u64);
    let at = dir.offset.checked_sub(tail_start).map(|a| a as usize);
    let m = match at.and_then(|a| tail.get(a..a + dir.len as usize)) {
        Some(env) => SstMeta::open_directory(env, keys)?,
        None => {
            let page = src.pages(0, &[dir], &raw).await?;
            SstMeta::open_directory(page[0].as_ref(), keys)?
        }
    };
    if m.sst_id != sst_id {
        return Err(Error::Corrupt("the object holds another SST"));
    }
    if m.object_len != object_len {
        return Err(Error::Corrupt(
            "directory and footer disagree on the length",
        ));
    }
    Ok(m)
}

/// A database's opened section: its section page, or the region page holding it when the
/// database is small.
pub(crate) struct Opened<P> {
    page: P,
    pub(crate) region: bool,
}

impl<P: AsRef<[u8]>> Opened<P> {
    /// The section.
    pub(crate) fn view(&self) -> Result<SectionView<'_>> {
        if self.region {
            SectionView::parse(RegionView::parse(self.page.as_ref())?.section()?)
        } else {
            SectionView::parse(self.page.as_ref())
        }
    }

    /// The region page, when the database is small.
    pub(crate) fn region(&self) -> Result<Option<RegionView<'_>>> {
        self.region
            .then(|| RegionView::parse(self.page.as_ref()))
            .transpose()
    }
}

/// An SST as a bucket sees it: its `SstMeta`, the clip its manifest entry gives it, and the keys
/// its sections open under.
#[derive(Clone)]
pub struct Sst<'m> {
    /// The directory and the manifest's extras.
    pub meta: &'m SstMeta,
    /// Keys outside the clip are not this SST's (after a split).
    pub clip: KeyRange,
    /// The keyring.
    pub keys: &'m dyn Keyring,
}

impl std::fmt::Debug for Sst<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sst")
            .field("sst_id", &self.meta.sst_id)
            .field("clip", &self.clip)
            .finish()
    }
}

impl<'m> Sst<'m> {
    /// An unclipped SST.
    pub fn new(meta: &'m SstMeta, keys: &'m dyn Keyring) -> Self {
        Sst {
            meta,
            clip: KeyRange::all(),
            keys,
        }
    }

    /// Opens database `row`'s section: from its region page when small, from the manifest's
    /// copy when large, else by its own read.
    pub(crate) async fn section<S: Sections>(
        &self,
        src: &S,
        row: &DbRow,
    ) -> Result<Opened<S::Page>> {
        if let Some(opened) = self.section_at_hand(src, row)? {
            return Ok(opened);
        }
        if row.is_small() {
            let dec = region_decoder(self.meta, row, self.keys);
            let page = src.page(row.db_id, row.region(), &dec).await?;
            return Ok(Opened { page, region: true });
        }
        let dec = database_decoder(self.meta, row, self.keys);
        let page = src.page(row.db_id, row.section(), &dec).await?;
        Ok(Opened {
            page,
            region: false,
        })
    }

    /// The same, if that takes no read.
    pub(crate) fn section_at_hand<S: Sections>(
        &self,
        src: &S,
        row: &DbRow,
    ) -> Result<Option<Opened<S::Page>>> {
        let (sh, region) = (row.section(), row.is_small());
        if let Some(page) = src.hit(if region { row.region() } else { sh }) {
            return Ok(Some(Opened { page, region }));
        }
        let Some(l) = row.large.as_ref().filter(|_| !region) else {
            return Ok(None);
        };
        let dec = database_decoder(self.meta, row, self.keys);
        let page = src.seeded(row.db_id, sh, &l.section, &dec)?;
        Ok(Some(Opened { page, region }))
    }

    /// One section of `row` read as its own page.
    pub(crate) async fn page<S: Sections>(
        &self,
        src: &S,
        row: &DbRow,
        h: Handle,
        kind: SectionKind,
        max: usize,
    ) -> Result<S::Page> {
        if let Some(page) = src.hit(h) {
            return Ok(page);
        }
        let dec = section_decoder(self.meta, row, self.keys, kind, max);
        src.page(row.db_id, h, &dec).await
    }

    /// The newest event for `key` at or below `ts`.
    pub async fn get<S: Sections>(&self, src: &S, key: &[u8], ts: u64) -> Result<Lookup> {
        if !self.clip.contains(key) {
            return Ok(Lookup::Absent);
        }
        let Some(row) = db_of(key).and_then(|db| self.meta.row(db)) else {
            return Ok(Lookup::Absent);
        };
        let opened = self.section(src, row).await?;
        let tomb = if row.has_tombstones() {
            opened.view()?.newest_tombstone(key, ts)?
        } else {
            None
        };
        let point = self.point(src, row, &opened, key, ts).await?;
        Ok(newest(point, tomb))
    }

    /// The newest point entry for `key` at or below `ts`: its timestamp and value (`None` for a
    /// Delete), which may hold the page.
    async fn point<S: Sections>(
        &self,
        src: &S,
        row: &DbRow,
        opened: &Opened<S::Page>,
        key: &[u8],
        ts: u64,
    ) -> Result<Option<Entry>> {
        let sec = opened.view()?;
        if sec.entries() == 0 {
            return Ok(None);
        }
        let Some(fh) = sec.find_filter(key)? else {
            return Ok(None);
        };
        let region = opened.region()?;
        let in_region =
            |h: Handle| -> Result<Option<&[u8]>> { region.map(|v| v.get(h.offset)).transpose() };
        let fpage;
        let fbytes = match in_region(fh)? {
            Some(b) => b,
            None => {
                fpage = match src.hit(fh) {
                    Some(page) => page,
                    // Not worth a read for a key that no partition reaches.
                    None if sec.find_index(key, ts)?.is_none() => return Ok(None),
                    None => {
                        let kind = SectionKind::Filter;
                        let dec = section_decoder(self.meta, row, self.keys, kind, MAX_PARTITION);
                        src.page(row.db_id, fh, &dec).await?
                    }
                };
                fpage.as_ref()
            }
        };
        if !Filter::parse(fbytes)?.may_contain(ribbon::key_hash(key)) {
            return Ok(None);
        }
        // Not before a filter at hand: most files a point read asks do not have the key.
        let Some(pi) = sec.find_index(key, ts)? else {
            return Ok(None);
        };
        let ih = sec.index(pi)?.2;
        let ipage;
        let ibytes = match in_region(ih)? {
            Some(b) => b,
            None => {
                ipage = self
                    .page(src, row, ih, SectionKind::Index, MAX_PARTITION)
                    .await?;
                ipage.as_ref()
            }
        };
        let view = PartitionView::open(ibytes)?;
        let Some(bi) = view.find(key, ts)? else {
            return Err(Error::Corrupt("index partition and section disagree"));
        };
        let handle = view.handle(bi, row.data_start, row.data_end)?;
        let page = self
            .page(src, row, handle, SectionKind::Block, MAX_BLOCK)
            .await?;
        prefetch_table(page.as_ref());
        entry_in::<S>(page, Hint::None, key, ts)
    }

    /// Bytes of data this file holds of `range`'s database.
    pub fn holds(&self, range: &KeyRange) -> u64 {
        let row = db_of(&range.start).and_then(|db| self.meta.row(db));
        row.map_or(0, |r| r.data_end - r.data_start)
    }

    /// Bytes of data this file holds in `range`, about: its index partitions there count as of
    /// one size, and one that `range` may begin or end within as half. Reads the database's
    /// section if it is not in hand, and no partition.
    pub async fn weigh<S: Sections>(&self, src: &S, range: &KeyRange) -> Result<u64> {
        let range = range.intersect(&self.clip);
        let Some(row) = db_of(&range.start).and_then(|db| self.meta.row(db)) else {
            return Ok(0);
        };
        let opened = self.section(src, row).await?;
        let sec = opened.view()?;
        let Some(first) = sec.find_index(&range.start, u64::MAX)? else {
            return Ok(0);
        };
        let all = sec.index_len();
        let end = range.end.as_deref();
        let end = end.map_or(Ok(None), |e| sec.find_index(e, u64::MAX))?;
        let halves = match end {
            Some(last) => 2 * (last - first) + 1,
            None => 2 * (all - first),
        };
        let halves = halves - usize::from(first > 0 && halves > 1);
        Ok(self.holds(&range) * halves as u64 / (2 * all as u64))
    }

    /// Keys to cut a scan of `range` at: the last of every `every`th block, so that a part between
    /// two of them is `every` blocks. To know them the first `fine` index partitions of the range
    /// are read, all at once, unless they are in hand; from there on a part is a partition's
    /// blocks.
    pub async fn fences<S: Sections>(
        &self,
        src: &S,
        range: &KeyRange,
        every: usize,
        fine: usize,
    ) -> Result<Vec<Vec<u8>>> {
        let range = range.intersect(&self.clip);
        let mut out = Vec::new();
        let Some(row) = db_of(&range.start).and_then(|db| self.meta.row(db)) else {
            return Ok(out);
        };
        let opened = self.section(src, row).await?;
        let sec = opened.view()?;
        let Some(first) = sec.find_index(&range.start, u64::MAX)? else {
            return Ok(out);
        };
        let region = opened.region()?;
        let mut parts = Vec::new();
        for i in first..sec.index_len() {
            let (last, _, h) = sec.index(i)?;
            let ends = range.end.as_deref().is_some_and(|e| last >= e);
            if region.is_some() || parts.len() < fine {
                parts.push(h);
            } else if !ends {
                out.push(last.to_vec());
            }
            if ends {
                break;
            }
        }
        let mut passed = 0;
        let mut cut = |bytes: &[u8]| -> Result<()> {
            let view = PartitionView::open(bytes)?;
            for i in view.find(&range.start, u64::MAX)?.unwrap_or(view.len())..view.len() {
                let (key, _) = view.fence(i)?;
                if range.end.as_deref().is_some_and(|e| key >= e) {
                    break;
                }
                passed += 1;
                if passed % every == 0 {
                    out.push(key.to_vec());
                }
            }
            Ok(())
        };
        match region {
            Some(region) => {
                for h in parts {
                    cut(region.get(h.offset)?)?;
                }
            }
            None => {
                let pages = parts
                    .into_iter()
                    .map(|h| self.page(src, row, h, SectionKind::Index, MAX_PARTITION));
                for page in try_join_all(pages).await? {
                    cut(page.as_ref())?;
                }
            }
        }
        Ok(out)
    }

    /// False only when no key with `prefix` is in the SST, by its prefix filters. `prefix` must
    /// be one of the SST's prefix lengths and hold a database id; otherwise the answer is true.
    pub async fn may_contain_prefix<S: Sections>(&self, src: &S, prefix: &[u8]) -> Result<bool> {
        let m = self.meta;
        if !m
            .prefix_lens
            .iter()
            .any(|&l| usize::from(l) == prefix.len())
        {
            return Ok(true);
        }
        let Some(db) = db_of(prefix) else {
            return Ok(true);
        };
        let Some(row) = m.row(db) else {
            return Ok(false);
        };
        let opened = self.section(src, row).await?;
        let range = KeyRange {
            start: prefix.to_vec(),
            end: successor(prefix),
        };
        let sec = opened.view()?;
        let region = opened.region()?;
        for i in 0..sec.filter_len() {
            let (first, last, h) = sec.filter(i)?;
            if !range.meets_closed(first, last) {
                continue;
            }
            let hit = match &region {
                Some(v) => {
                    Filter::parse(v.get(h.offset)?)?.may_contain(ribbon::prefix_hash(prefix))
                }
                None => {
                    let p = self
                        .page(src, row, h, SectionKind::Filter, MAX_PARTITION)
                        .await?;
                    Filter::parse(p.as_ref())?.may_contain(ribbon::prefix_hash(prefix))
                }
            };
            if hit {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// The first key after every key that starts with `prefix`; none if there is no such key.
pub fn successor(prefix: &[u8]) -> Option<Vec<u8>> {
    let mut s = prefix.to_vec();
    while let Some(last) = s.pop() {
        if last < 0xFF {
            s.push(last + 1);
            return Some(s);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn successors_bound_prefixes() {
        assert_eq!(successor(b"ab"), Some(b"ac".to_vec()));
        assert_eq!(successor(&[1, 0xFF]), Some(vec![2]));
        assert_eq!(successor(&[0xFF, 0xFF]), None);
        assert_eq!(successor(b""), None);
    }
}
