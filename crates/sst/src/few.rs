//! The entries of many short key ranges at once ([`Sst::few`]), as a join looks up keys in an index:
//! each step is taken for all ranges before the next, as [`Sst::get_many`] does for keys.

use crate::block::{Block, BlockCursor};
use crate::bound::db_of;
use crate::entry::{KeyRange, Kind, cmp_key};
use crate::error::{Error, Result};
use crate::many::{Blocks, Missing, Sought, Within, search_all};
use crate::reader::Sst;
use crate::source::Sections;

/// The most entries read of one range, versions included. A range with more is one for a scan.
const MOST: usize = 256;

/// Where one entry lies.
#[derive(Clone, Copy, Debug)]
struct At {
    key: u32,
    value: u32,
    end: u32,
    put: bool,
    ts: u64,
}

/// The newest version of each key in some ranges, in the order of the keys, copied.
#[derive(Debug, Default)]
pub struct Few {
    data: Vec<u8>,
    entries: Vec<At>,
    /// How many ranges it knows whole, the first ones.
    whole: usize,
}

/// How far the walk over a range has come.
struct Walk {
    /// The entries that may still be read; none once an entry had no room.
    left: usize,
    /// The bytes that all ranges may have.
    room: usize,
    /// The version that counts of the key it is at is known.
    settled: bool,
}

impl Walk {
    fn new(room: usize) -> Self {
        Walk {
            left: MOST,
            room,
            settled: false,
        }
    }
}

/// One of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FewEntry<'a> {
    /// The key.
    pub key: &'a [u8],
    /// The version's timestamp.
    pub ts: u64,
    /// The row, none for a delete.
    pub value: Option<&'a [u8]>,
}

impl Few {
    /// How many of the ranges asked for, from the first on, it has every entry of. Those of others
    /// it may lack.
    pub fn whole(&self) -> usize {
        self.whole
    }

    /// Its entry `i`, in the order of their keys; none after the last.
    #[inline]
    pub fn get(&self, i: usize) -> Option<FewEntry<'_>> {
        let at = self.entries.get(i)?;
        let value = &self.data[at.value as usize..at.end as usize];
        Some(FewEntry {
            key: &self.data[at.key as usize..at.value as usize],
            ts: at.ts,
            value: at.put.then_some(value),
        })
    }

    #[inline]
    fn push(&mut self, c: &BlockCursor, page: &[u8], put: bool) {
        let key = self.data.len() as u32;
        self.data.extend_from_slice(c.key());
        let value = self.data.len() as u32;
        if put {
            self.data.extend_from_slice(&page[c.value()]);
        }
        self.entries.push(At {
            key,
            value,
            end: self.data.len() as u32,
            put,
            ts: c.ts(),
        });
    }

    /// Adds the newest version at or below `ts` of each key of a range in `page`, from `from` on, where
    /// `c` is about to come to it. Whether the range ends there.
    fn walk(
        &mut self,
        c: &mut BlockCursor,
        block: &Block<'_>,
        page: &[u8],
        (from, end): (&[u8], Option<&[u8]>),
        ts: u64,
        on: &mut Walk,
    ) -> Result<bool> {
        let entries = block.entries();
        let mut some = c.pass(entries, from)?;
        while some {
            if end.is_some_and(|e| cmp_key(c.key(), e).is_ge()) {
                return Ok(true);
            }
            if on.left == 0 || self.data.len() + c.key().len() + c.value().len() > on.room {
                on.left = 0;
                return Ok(false);
            }
            on.left -= 1;
            let again = match c.repeats() {
                Some(again) => again,
                None => on.settled && self.last_key() == Some(c.key()),
            };
            on.settled &= again;
            if !on.settled && c.ts() <= ts {
                on.settled = true;
                self.push(c, page, c.kind() == Some(Kind::Put));
            }
            some = c.advance(entries)?;
        }
        Ok(false)
    }

    fn last_key(&self) -> Option<&[u8]> {
        self.get(self.entries.len().checked_sub(1)?).map(|e| e.key)
    }
}

impl Sst<'_> {
    /// The newest version at or below `ts` of each key in `ranges`, those of one database, in order
    /// and apart from each other: all of the first [`Few::whole`] of them. That may be none, if the
    /// first is long or a range tombstone may hide some of it: a scan reads it. Blocks not at hand are
    /// read in as many rounds as one lookup takes. `room` bounds the bytes of the answer, and those of
    /// the blocks held at once.
    pub async fn few<S: Sections>(
        &self,
        src: &S,
        ranges: &[KeyRange],
        ts: u64,
        (room, blocks): (usize, usize),
    ) -> Result<Few> {
        let mut few = Few::default();
        let db = ranges.first().and_then(|r| db_of(&r.start));
        if ranges.iter().any(|r| db_of(&r.start) != db) {
            return Err(Error::Internal("ranges of several databases"));
        }
        let Some(row) = db.and_then(|db| self.meta.row(db)) else {
            few.whole = ranges.len();
            return Ok(few);
        };
        if row.has_tombstones() {
            return Ok(few);
        }
        let opened = self.section(src, row).await?;
        let sec = opened.view()?;
        if sec.entries() == 0 {
            few.whole = ranges.len();
            return Ok(few);
        }
        // What of each range is this file's to tell.
        let clip = (&*self.clip.start, self.clip.end.as_deref());
        let froms: Vec<&[u8]> = ranges.iter().map(|r| clip.0.max(&*r.start)).collect();
        let ends = ranges.iter().map(|r| match (r.end.as_deref(), clip.1) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        });
        let ends: Vec<Option<&[u8]>> = ends.collect();
        let asked = (0..ranges.len()).filter(|i| ends[*i].is_none_or(|e| froms[*i] < e));
        let asked: Vec<u32> = asked.map(|i| i as u32).collect();
        let region = opened.region()?;
        let within = Within { row, sec, region };
        let keys = Sought {
            keys: &froms,
            ends: &ends,
            ts: u64::MAX,
        };
        let mut c = BlockCursor::new();
        // Often a file has none of a table's keys, or of an index's: then all ranges, as they are in
        // order, lie in the one block where those would be.
        if let [first, .., last] = *asked {
            let both = [first, last];
            let both = self.blocks(src, &within, &both, keys, blocks, Missing::Leave);
            // It is no more than a look: what is not at hand is read below for all of them.
            let both = both.await?;
            if let [a, b] = &*both.wants
                && a.part == b.part
                && !b.more
                && both.cold.is_empty()
            {
                let page = both.parts.pages[a.part as usize].as_ref();
                let page = page.ok_or(Error::Corrupt("no page"))?.as_ref();
                let block = Block::open(page)?;
                few.whole = ranges.len();
                for i in asked {
                    let i = i as usize;
                    let to = (froms[i], ends[i]);
                    // The entry that ended the last range may be past this one, too.
                    if c.kind().is_some() && to.1.is_some_and(|e| cmp_key(c.key(), e).is_ge()) {
                        continue;
                    }
                    c.enter(page, Some(to.0))?;
                    let mut on = Walk::new(room);
                    let ended = few.walk(&mut c, &block, page, to, ts, &mut on)?;
                    if !ended && on.left == 0 {
                        few.whole = i;
                        break;
                    }
                }
                return Ok(few);
            }
        }
        let found = self.blocks(src, &within, &asked, keys, blocks, Missing::Read);
        let Blocks {
            parts,
            wants,
            stopped,
            ..
        } = found.await?;
        let froms_at = (&*froms, u64::MAX);
        let searches = search_all(&parts.pages, &wants, froms_at, |b| {
            Some(b.search_restarts())
        })?;
        few.data.reserve(wants.len() * 64);
        few.entries.reserve(wants.len());
        // The range walked, how far, and whether it ended.
        let (mut at, mut on, mut ended) = (u32::MAX, Walk::new(room), false);
        for (n, (w, search)) in wants.iter().zip(searches).enumerate() {
            let i = w.key as usize;
            if w.key != at {
                (at, on) = (w.key, Walk::new(room));
            } else if ended {
                continue;
            }
            let page = parts.pages[w.part as usize].as_ref();
            let page = page.ok_or(Error::Corrupt("no page"))?.as_ref();
            let search = search.ok_or(Error::Corrupt("no search"))?;
            let block = Block::open(page)?;
            c.enter_at(&block, search);
            ended = few.walk(&mut c, &block, page, (froms[i], ends[i]), ts, &mut on)?;
            // Behind the last block a range has no more.
            ended |= !w.more && on.left > 0;
            let goes_on = on.left > 0 && wants.get(n + 1).is_some_and(|next| next.key == at);
            if !(ended || goes_on) {
                few.whole = i;
                return Ok(few);
            }
        }
        few.whole = stopped.unwrap_or(ranges.len());
        Ok(few)
    }
}
