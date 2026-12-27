//! One input SST as a stream of its entries in order, within the job's range and the SST's
//! clip. It holds one round of a scan at a time: at most `window` reads of ≤ 4 MiB, which decode
//! to at most `window` × `max_blocks` blocks' target size, or to one block.

use pscale_sst::block::{Block, BlockCursor, TARGET_BLOCK};
use pscale_sst::entry::{EntryRef, KeyRange, RangeTombstone, cmp_key};
use pscale_sst::error::{Error, Result};
use pscale_sst::scan::{Scan, ScanBlock, ScanSpec};
use pscale_sst::{Hashed, Sections, Sst, Sum};
use std::cmp::Ordering;
use std::collections::VecDeque;

/// An input's position: the round of blocks it holds and a cursor in one of them.
pub(crate) struct Input<'a, S: Sections> {
    sst: Sst<'a>,
    src: &'a S,
    scan: Scan,
    range: KeyRange,
    blocks: Vec<ScanBlock<S::Page>>,
    bi: usize,
    end: usize,
    cur: BlockCursor,
    live: bool,
    past_start: bool,
    peak: usize,
    /// The databases still to be read, the one being read first, with what their entries add up to by the
    /// file; nothing where the range leaves some out. And what was read of the first so far.
    dbs: VecDeque<(u64, Option<Sum>)>,
    read: Sum,
}

fn entries_len(page: &[u8]) -> Result<usize> {
    Ok(Block::parse(page)?.entries().len())
}

impl<'a, S: Sections> Input<'a, S> {
    /// Plans the scan of `range`, reading its index and tombstones but no block: the input is
    /// not on an entry until [`Input::advance`].
    pub(crate) async fn plan(
        sst: Sst<'a>,
        src: &'a S,
        range: KeyRange,
        window: usize,
        max_blocks: usize,
        sums: bool,
    ) -> Result<Self> {
        let mut spec = ScanSpec::new(range.clone(), u64::MAX);
        spec.window = window;
        spec.max_blocks = max_blocks;
        spec.sums = sums;
        // Blocks of one large value each count for what they hold.
        spec.round_bytes = (window * max_blocks).saturating_mul(TARGET_BLOCK);
        let scan = Scan::plan(&sst, src, &spec).await?;
        let me = Input {
            sst,
            src,
            dbs: scan.sums().collect(),
            scan,
            range,
            blocks: Vec::new(),
            bi: 0,
            end: 0,
            cur: BlockCursor::new(),
            live: true,
            past_start: false,
            peak: 0,
            read: Sum::default(),
        };
        Ok(me)
    }

    /// The range tombstones of the databases the input touches, clipped to its range.
    pub(crate) fn tombstones(&self) -> impl Iterator<Item = RangeTombstone> + '_ {
        self.scan.tombstones().iter().filter_map(|t| {
            let r = KeyRange::new(&t.start, &t.end).intersect(&self.range);
            (!r.is_empty()).then(|| RangeTombstone {
                start: r.start,
                end: r.end.unwrap_or_else(|| t.end.clone()),
                ts: t.ts,
            })
        })
    }

    /// True while the input is on an entry.
    pub(crate) fn live(&self) -> bool {
        self.live
    }

    /// The entry the input is on; only while [`Input::live`].
    pub(crate) fn entry(&self) -> EntryRef<'_> {
        let page = self.blocks[self.bi].data.as_ref();
        self.cur
            .entry(&page[..self.end])
            .expect("a live input is on an entry")
    }

    /// Counts the entry the input is on as read, by its hashes: every one of them is, before
    /// [`Input::advance`] goes past it.
    pub(crate) fn note(&mut self, h: Hashed) {
        self.read += h.sum;
    }

    /// Called at each round and at the end: the entries of each database before the one that is read now, if
    /// there is one, must add up to what its file says, also of one that no round had anything of.
    fn settle(&mut self) -> Result<()> {
        let now = self.scan.sums().next().map(|(db, _)| db);
        while let Some((_, sum)) = self.dbs.pop_front_if(|(db, _)| Some(*db) != now) {
            let read = std::mem::take(&mut self.read);
            if sum.is_some_and(|sum| sum != read) {
                return Err(Error::Unsound("the entries of a file read"));
            }
        }
        Ok(())
    }

    /// The key and timestamp the input is on.
    pub(crate) fn head(&self) -> (&[u8], u64) {
        (self.cur.key(), self.cur.ts())
    }

    /// The most bytes of decoded blocks the input has held: its largest round.
    pub(crate) fn peak(&self) -> usize {
        self.peak
    }

    /// Bytes of decoded blocks the input holds now.
    fn held(&self) -> usize {
        self.blocks.iter().map(|b| b.data.as_ref().len()).sum()
    }

    /// Moves to the next entry in range, fetching the next round when the blocks run out;
    /// false at the end.
    pub(crate) async fn advance(&mut self) -> Result<bool> {
        loop {
            if let Some(b) = self.blocks.get(self.bi) {
                let page = b.data.as_ref();
                if self.cur.advance(&page[..self.end])? {
                    let k = self.cur.key();
                    // Keys ascend: once one reaches the start, every later one does.
                    if !self.past_start {
                        if cmp_key(k, &self.range.start) == Ordering::Less {
                            continue;
                        }
                        self.past_start = true;
                    }
                    if self
                        .range
                        .end
                        .as_deref()
                        .is_some_and(|e| cmp_key(k, e) != Ordering::Less)
                    {
                        continue;
                    }
                    return Ok(true);
                }
                self.bi += 1;
                self.cur.reset();
                if let Some(b) = self.blocks.get(self.bi) {
                    self.end = entries_len(b.data.as_ref())?;
                }
                continue;
            }
            // Drop the spent round's pages before fetching the next.
            self.blocks.clear();
            match self.scan.next_round(&self.sst, self.src).await? {
                None => {
                    self.live = false;
                    self.settle()?;
                    return Ok(false);
                }
                Some(blocks) => {
                    self.blocks = blocks;
                    self.settle()?;
                    self.peak = self.peak.max(self.held());
                    self.bi = 0;
                    self.cur.reset();
                    match self.blocks.first() {
                        Some(b) => self.end = entries_len(b.data.as_ref())?,
                        None => return Err(Error::Corrupt("an empty scan round")),
                    }
                }
            }
        }
    }
}

/// Inputs whose ranges are disjoint and ascending (a sorted run's SSTs), read one after another
/// as one stream: only the one being read holds blocks, so a run of any length costs one
/// input's memory. A single L0 SST is a chain of one.
pub(crate) struct Chain<'a, S: Sections> {
    parts: Vec<Input<'a, S>>,
    at: usize,
}

impl<'a, S: Sections> Chain<'a, S> {
    /// Moves to the first entry of the first part that has one; `parts` are planned, not
    /// advanced, and in key order with disjoint ranges.
    pub(crate) async fn open(parts: Vec<Input<'a, S>>) -> Result<Self> {
        let mut me = Chain { parts, at: 0 };
        while let Some(p) = me.parts.get_mut(me.at) {
            if p.advance().await? {
                break;
            }
            me.at += 1;
        }
        Ok(me)
    }

    /// The range tombstones of every part.
    pub(crate) fn tombstones(&self) -> impl Iterator<Item = RangeTombstone> + '_ {
        self.parts.iter().flat_map(Input::tombstones)
    }

    /// True while the chain is on an entry.
    pub(crate) fn live(&self) -> bool {
        self.parts.get(self.at).is_some_and(Input::live)
    }

    /// The entry the chain is on; only while [`Chain::live`].
    pub(crate) fn entry(&self) -> EntryRef<'_> {
        self.parts[self.at].entry()
    }

    /// The key and timestamp the chain is on.
    pub(crate) fn head(&self) -> (&[u8], u64) {
        self.parts[self.at].head()
    }

    /// Counts the entry the chain is on as read ([`Input::note`]).
    pub(crate) fn note(&mut self, h: Hashed) {
        self.parts[self.at].note(h);
    }

    /// The most bytes of decoded blocks the chain has held: one part's at a time.
    pub(crate) fn peak(&self) -> usize {
        self.parts.iter().map(Input::peak).max().unwrap_or(0)
    }

    /// Moves to the next entry, into the next part when one runs out; false at the end.
    pub(crate) async fn advance(&mut self) -> Result<bool> {
        while let Some(p) = self.parts.get_mut(self.at) {
            if p.advance().await? {
                return Ok(true);
            }
            self.at += 1;
        }
        Ok(false)
    }
}
