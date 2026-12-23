//! Point reads of many keys at once ([`Sst::get_many`]): each step is taken for all of them before
//! the next, so that what one key waits for, a line of memory or a block, is on its way while
//! others are looked at, and the blocks not at hand are read in one round.

use crate::block::{Block, Search, prefetch_table};
use crate::bound::db_of;
use crate::crypt::SectionKind;
use crate::decode::section_decoder;
use crate::error::{Error, Result};
use crate::index::{Handle, PartitionView};
use crate::lookup::{Lookup, entry_in, newest};
use crate::meta::DbRow;
use crate::reader::{MAX_BLOCK, MAX_PARTITION, Sst};
use crate::region::RegionView;
use crate::ribbon::{self, Filter};
use crate::source::Sections;
use futures_util::future::FutureExt;

/// How many keys further on a step asks for memory: more than the CPU's line buffers wait for at
/// once is of no use.
const AHEAD: usize = 8;

/// A key that a step still has to do with.
struct Want {
    /// Which key.
    key: u32,
    /// Which of the parts the step reads it in.
    part: u32,
}

/// The parts of a file that a step reads.
struct Parts<P> {
    handles: Vec<Handle>,
    /// Theirs, unless they lie in a small database's region.
    pages: Vec<Option<P>>,
    /// How many bytes the parts may still have.
    room: usize,
}

impl<P: AsRef<[u8]> + Clone> Parts<P> {
    fn new(keys: usize, room: usize) -> Self {
        Self {
            handles: Vec::with_capacity(keys),
            pages: Vec::new(),
            room,
        }
    }

    /// The number of the part at `h`. Neighbouring keys ask for one part again and again, or for
    /// one of a few: it is listed once for those, and may be listed again for others.
    #[inline]
    fn at(&mut self, h: Handle) -> u32 {
        const LOOK: usize = 4;
        let from = self.handles.len().saturating_sub(LOOK);
        let known = self.handles[from..].iter().rposition(|o| *o == h);
        known.map_or(self.handles.len(), |i| from + i) as u32
    }

    /// `key` is looked up in the part at `h`, of `size` bytes; `None` if there is no room for that
    /// beside the parts of other keys.
    #[inline]
    fn want(&mut self, key: u32, h: Handle, size: u32) -> Option<Want> {
        let part = self.at(h);
        if part as usize == self.handles.len() {
            let left = self.room.checked_sub(size as usize);
            if left.is_none() && key > 0 {
                return None;
            }
            self.room = left.unwrap_or(0);
            self.handles.push(h);
        }
        Some(Want { key, part })
    }

    /// Takes those at hand. Whether others are missing.
    fn hit<S: Sections<Page = P>>(&mut self, src: &S) -> bool {
        self.pages.clear();
        self.pages.extend(self.handles.iter().map(|h| src.hit(*h)));
        self.misses()
    }

    fn misses(&self) -> bool {
        self.pages.iter().any(Option::is_none)
    }

    fn bytes<'a>(&'a self, i: usize, region: Option<RegionView<'a>>) -> Result<&'a [u8]> {
        match (self.pages.get(i), region) {
            (Some(Some(p)), _) => Ok(p.as_ref()),
            (_, Some(r)) => r.get(self.handles[i].offset),
            _ => Err(Error::Corrupt("no page")),
        }
    }

    /// Leaves the keys whose part is at hand, and those others that `keep` wants, with their parts.
    fn keep(
        &mut self,
        wants: &mut Vec<Want>,
        mut keep: impl FnMut(u32) -> Result<bool>,
    ) -> Result<()> {
        let mut left = Parts::new(self.handles.len(), usize::MAX);
        let mut kept = Vec::with_capacity(wants.len());
        for w in &*wants {
            let part = w.part as usize;
            if self.pages[part].is_some() || keep(w.key)? {
                let want = left.want(w.key, self.handles[part], 0);
                if left.pages.len() < left.handles.len() {
                    left.pages.push(self.pages[part].clone());
                }
                kept.extend(want);
            }
        }
        (left.room, *wants) = (self.room, kept);
        *self = left;
        Ok(())
    }
}

/// What a lookup of many keys does about parts of the file that are not at hand.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Missing {
    /// Reads them.
    Read,
    /// Leaves out the keys that need them.
    Leave,
}

impl Sst<'_> {
    /// What [`Sst::get`] says of the first of `keys`, all of one database, in their order: of as many
    /// as have their blocks in `room` bytes, and of one at least. What the blocks take is taken from
    /// `room`. It asks for no more than those reads would one by one, in as many rounds as one of
    /// them takes; sorted keys share the most work. It holds the pages of the blocks the keys lie in
    /// until it ends, and those with a row until the caller drops it.
    pub async fn get_many<S: Sections>(
        &self,
        src: &S,
        keys: &[&[u8]],
        ts: u64,
        room: &mut usize,
    ) -> Result<Vec<Lookup>> {
        let found = self.look(src, keys, ts, room, Missing::Read).await?;
        let all = found
            .into_iter()
            .map(|l| l.ok_or(Error::Corrupt("no page")));
        all.collect()
    }

    /// The same without a read: `None` for a key that needs one.
    pub fn at_hand<S: Sections>(
        &self,
        src: &S,
        keys: &[&[u8]],
        ts: u64,
        room: &mut usize,
    ) -> Result<Vec<Option<Lookup>>> {
        let look = self.look(src, keys, ts, room, Missing::Leave);
        look.now_or_never()
            .unwrap_or(Err(Error::Internal("a lookup at hand waits")))
    }

    async fn look<S: Sections>(
        &self,
        src: &S,
        keys: &[&[u8]],
        ts: u64,
        room: &mut usize,
        missing: Missing,
    ) -> Result<Vec<Option<Lookup>>> {
        let mut found = Vec::with_capacity(keys.len());
        found.resize(keys.len(), Some(Lookup::Absent));
        let db = keys.first().and_then(|k| db_of(k));
        if keys.iter().any(|k| db_of(k) != db) {
            return Err(Error::Internal("keys of several databases"));
        }
        let Some(row) = db.and_then(|db| self.meta.row(db)) else {
            return Ok(found);
        };
        let opened = match self.section_at_hand(src, row)? {
            Some(opened) => opened,
            None if missing == Missing::Leave => return Ok(vec![None; keys.len()]),
            None => self.section(src, row).await?,
        };
        let sec = opened.view()?;
        let region = opened.region()?;
        if row.has_tombstones() {
            for (to, key) in found.iter_mut().zip(keys) {
                if self.clip.contains(key) {
                    *to = Some(newest(None, sec.newest_tombstone(key, ts)?));
                }
            }
        }
        if sec.entries() == 0 {
            return Ok(found);
        }

        // Those not at hand, for `Missing::Leave`.
        let mut cold = Vec::new();
        let mut end = keys.len();
        let mut parts = Parts::new(4, *room);
        let mut wants = Vec::with_capacity(keys.len());
        for (i, key) in keys.iter().enumerate() {
            if self.clip.contains(key)
                && let Some(h) = sec.find_filter(key)?
            {
                let Some(want) = parts.want(i as u32, h, h.len) else {
                    end = i;
                    break;
                };
                wants.push(want);
            }
        }
        if region.is_none() && parts.hit(src) {
            // Not worth a read for keys that no partition reaches.
            parts.keep(&mut wants, |k| {
                let reached = sec.find_index(keys[k as usize], ts)?.is_some();
                if reached && missing == Missing::Leave {
                    cold.push(k);
                }
                Ok(reached && missing == Missing::Read)
            })?;
            if parts.misses() {
                self.fetch(src, row, &mut parts, SectionKind::Filter)
                    .await?;
            }
        }
        let filters = (0..parts.handles.len()).map(|i| Filter::parse(parts.bytes(i, region)?));
        let filters = filters.collect::<Result<Vec<_>>>()?;
        let hashes: Vec<u64> = (wants.iter())
            .map(|w| ribbon::key_hash(keys[w.key as usize]))
            .collect();
        let ask = |i: usize| {
            if let Some(w) = wants.get(i) {
                filters[w.part as usize].prefetch(hashes[i]);
            }
        };
        (0..AHEAD).for_each(ask);
        let mut held = Vec::with_capacity(wants.len());
        for (i, w) in wants.iter().enumerate() {
            ask(i + AHEAD);
            if filters[w.part as usize].may_contain(hashes[i]) {
                held.push(w.key);
            }
        }
        drop(filters);

        let mut parts = Parts::new(4, *room);
        wants.clear();
        for key in held {
            if let Some(i) = sec.find_index(keys[key as usize], ts)? {
                let h = sec.index(i)?.2;
                let Some(want) = parts.want(key, h, h.len) else {
                    end = key as usize;
                    break;
                };
                wants.push(want);
            }
        }
        if region.is_none() && parts.hit(src) {
            if missing == Missing::Leave {
                parts.keep(&mut wants, |k| {
                    cold.push(k);
                    Ok(false)
                })?;
            }
            if parts.misses() {
                self.fetch(src, row, &mut parts, SectionKind::Index).await?;
            }
        }
        let views = (0..parts.handles.len()).map(|i| PartitionView::open(parts.bytes(i, region)?));
        let views = views.collect::<Result<Vec<_>>>()?;
        let mut blocks = Parts::new(wants.len(), *room);
        let mut sought = Vec::with_capacity(wants.len());
        for w in &wants {
            let view = &views[w.part as usize];
            let Some(i) = view.find(keys[w.key as usize], ts)? else {
                return Err(Error::Corrupt("index partition and section disagree"));
            };
            let (h, size) = view.place(i, row.data_start, row.data_end)?;
            let Some(want) = blocks.want(w.key, h, size) else {
                end = w.key as usize;
                break;
            };
            sought.push(want);
        }
        let mut wants = sought;
        if blocks.hit(src) {
            if missing == Missing::Leave {
                blocks.keep(&mut wants, |k| {
                    cold.push(k);
                    Ok(false)
                })?;
            }
            if blocks.misses() {
                self.fetch(src, row, &mut blocks, SectionKind::Block)
                    .await?;
            }
        }
        *room = blocks.room;

        let searches = search_all(&blocks.pages, &wants, keys, ts)?;
        let ask_table = |pages: &[Option<S::Page>], i: usize| {
            let page = wants.get(i).and_then(|w| pages[w.part as usize].as_ref());
            page.iter().for_each(|p| prefetch_table(p.as_ref()));
        };
        let ask = |pages: &[Option<S::Page>], i: usize| {
            if let Some(w) = wants.get(i)
                && let Some(page) = &pages[w.part as usize]
                && let Ok(b) = Block::open(page.as_ref())
            {
                b.prefetch_entry(keys[w.key as usize]);
            }
        };
        let mut uses = vec![0u32; blocks.handles.len()];
        wants.iter().for_each(|w| uses[w.part as usize] += 1);
        (0..2 * AHEAD).for_each(|i| ask_table(&blocks.pages, i));
        (0..AHEAD).for_each(|i| ask(&blocks.pages, i));
        for (i, w) in wants.iter().enumerate() {
            ask_table(&blocks.pages, i + 2 * AHEAD);
            ask(&blocks.pages, i + AHEAD);
            let (part, at) = (w.part as usize, &mut blocks.pages[w.part as usize]);
            uses[part] -= 1;
            // The last key of a block takes the page: no second count of its readers.
            let page = if uses[part] == 0 {
                at.take()
            } else {
                at.clone()
            };
            let page = page.ok_or(Error::Corrupt("no page"))?;
            let key = w.key as usize;
            let point = entry_in::<S>(page, searches[i], keys[key], ts)?;
            let tomb = found[key].as_ref().and_then(Lookup::rank);
            found[key] = Some(newest(point, tomb.map(|(t, _)| t)));
        }
        cold.iter().for_each(|k| found[*k as usize] = None);
        found.truncate(end);
        Ok(found)
    }

    /// Reads the parts in one round: those at hand too, so that they split no read.
    async fn fetch<S: Sections>(
        &self,
        src: &S,
        row: &DbRow,
        parts: &mut Parts<S::Page>,
        kind: SectionKind,
    ) -> Result<()> {
        let max = match kind {
            SectionKind::Block => MAX_BLOCK,
            _ => MAX_PARTITION,
        };
        let dec = section_decoder(self.meta, row, self.keys, kind, max);
        // None is held while others are on their way.
        parts.pages.clear();
        let pages = src.pages(row.db_id, &parts.handles, &dec).await?;
        parts.pages = pages.into_iter().map(Some).collect();
        Ok(())
    }
}

/// Finds where in its block each key lies if the blocks have no head tables, as those of very short
/// rows: for all keys one step at a time, as each step waits for memory. The blocks of one table are
/// alike, so the first tells.
fn search_all<P: AsRef<[u8]>>(
    pages: &[Option<P>],
    wants: &[Want],
    keys: &[&[u8]],
    ts: u64,
) -> Result<Vec<Option<Search>>> {
    let page = |w: &Want| pages[w.part as usize].as_ref().map_or(&[][..], P::as_ref);
    let mut searches = vec![None; wants.len()];
    let Some(first) = wants.first() else {
        return Ok(searches);
    };
    if Block::open(page(first))?.search().is_none() {
        return Ok(searches);
    }
    wants.iter().for_each(|w| prefetch_table(page(w)));
    let mut open = Vec::with_capacity(wants.len());
    for (i, w) in wants.iter().enumerate() {
        let block = Block::open(page(w))?;
        if let Some(s) = block.search() {
            block.prefetch_search(&s);
            open.push((i, block, s));
        }
    }
    let mut left = !open.is_empty();
    while left {
        left = false;
        for (i, block, s) in &mut open {
            left |= block.halve(s, keys[wants[*i].key as usize], ts)?;
        }
    }
    for (i, _, s) in open {
        searches[i] = Some(s);
    }
    Ok(searches)
}
