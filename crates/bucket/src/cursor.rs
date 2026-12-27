//! A range scan over a view's files: a merge of its chains, one live row per key, that lends
//! rows out of the blocks it holds.
//!
//! Steps are synchronous; [`Cursor::advance`] says when a chain has run out of blocks and
//! [`Cursor::fill`] fetches for all that have, at once. A cursor starts with one block a chain
//! and doubles, so a scan stopped early reads little.

use std::cmp::Ordering;
use std::ops::Range;
use std::sync::Arc;

use bytes::Bytes;
use futures_util::future::try_join_all;
use pscale_clock::Timestamp;
use pscale_sst::block::{BlockCursor, Key, Settled, prefetch_block};
use pscale_sst::entry::{cmp_entry, cmp_key};
use pscale_sst::scan::{Scan, ScanBlock, ScanSpec};
use pscale_sst::{KeyRange, Kind, RangeTombstone, Result};

use crate::gone::{Dead, Trail};
use crate::view::{Chain, View};

/// The most blocks one read of a scan holds.
pub const READ_BLOCKS: usize = 128;
/// The reads of one chain in flight.
const WINDOW: usize = 2;
/// The decoded bytes one scan aims to hold, shared by its chains in proportion to their files.
pub const SCAN_BYTES: usize = 8 << 20;
/// The least a chain's share is, unless there are so many chains that an equal part is less.
const LEAST_BYTES: usize = 256 << 10;

/// Where a scan stands after a step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum At {
    /// On a row.
    Row,
    /// Blocks are missing: [`Cursor::fill`], then step again.
    Fill,
    /// Past the last row.
    End,
}

/// A chain's position.
#[derive(Default)]
struct Source {
    /// The decoded bytes a round of its reads aims at.
    share: usize,
    /// The blocks of a file's first round.
    first: usize,
    /// Range tombstones of the files opened, until the cursor takes them. Kept here, so that a
    /// fill that failed or was given up loses none.
    tombs: Vec<RangeTombstone>,
    /// The chain's file being read, and the keys wanted from it: its blocks may hold others.
    file: usize,
    want: KeyRange,
    scan: Option<Scan>,
    blocks: Vec<ScanBlock<Bytes>>,
    block: usize,
    /// Where the current block's entries end.
    end: usize,
    cur: BlockCursor,
    past_start: bool,
    state: State,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum State {
    /// On an entry.
    On,
    /// Out of blocks.
    #[default]
    Dry,
    /// On an entry of a block it has given back.
    Away,
    /// Out of files.
    Done,
}

impl Source {
    /// Moves to the next entry of the blocks held that is in range, or runs dry.
    #[inline]
    fn step(&mut self) -> Result<()> {
        while let Some(b) = self.blocks.get(self.block) {
            if self.cur.advance(&b.data[..self.end])? {
                let k = self.cur.key();
                if !self.past_start {
                    if cmp_key(k, &self.want.start).is_lt() {
                        continue;
                    }
                    self.past_start = true;
                }
                let end = self.want.end.as_deref();
                if !b.within && end.is_some_and(|e| cmp_key(k, e).is_ge()) {
                    self.next_file();
                    break;
                }
                self.state = State::On;
                return Ok(());
            }
            self.block += 1;
            self.enter()?;
        }
        self.blocks.clear();
        self.state = State::Dry;
        Ok(())
    }

    /// Leaves the current file.
    fn next_file(&mut self) {
        self.scan = None;
        self.file += 1;
        self.past_start = false;
    }

    /// Starts the current block.
    fn enter(&mut self) -> Result<()> {
        if let Some(b) = self.blocks.get(self.block) {
            let from = (!self.past_start).then_some(&*self.want.start);
            self.end = self.cur.enter(&b.data, from)?;
            if let Some(next) = self.blocks.get(self.block + 1) {
                prefetch_block(&next.data);
            }
        }
        Ok(())
    }

    /// Gives back its blocks, and stays where it is.
    fn pause(&mut self) {
        if self.state == State::On
            && let Some(scan) = &mut self.scan
        {
            scan.give_back(self.block);
            self.blocks.clear();
            self.block = 0;
            self.state = State::Away;
        }
    }

    /// Fetches until the source is on an entry or done.
    async fn load(&mut self, view: &View, chain: usize, range: &KeyRange, at: u64) -> Result<()> {
        let files = &view.chains()[chain].files;
        if self.state == State::Away
            && let Some(scan) = &mut self.scan
        {
            let f = &files[self.file];
            let blocks = scan.next_round(&view.sst(f), &f.object).await?;
            // The first is the one it is in.
            self.blocks = blocks.expect("blocks were given back");
            self.state = State::On;
        }
        while self.state == State::Dry {
            let Some(f) = files.get(self.file) else {
                self.state = State::Done;
                break;
            };
            let sst = view.sst(f);
            let Some(scan) = &mut self.scan else {
                let clipped = range.intersect(&f.extent);
                if clipped.is_empty() || view.meta(f).min_ts > at {
                    self.file += 1;
                    continue;
                }
                self.want = clipped.clone();
                let mut spec = ScanSpec::new(clipped, at);
                (spec.window, spec.max_blocks) = (WINDOW, READ_BLOCKS);
                (spec.first_blocks, spec.round_bytes) = (self.first, self.share);
                let scan = Scan::plan(&sst, &f.object, &spec).await?;
                // Outside the file's part of the range they are not this bucket's.
                let seen = scan.tombstones().iter().filter(|t| t.ts <= at);
                self.tombs.extend(seen.filter_map(|t| {
                    let r = self.want.intersect(&KeyRange::new(&t.start, &t.end));
                    (!r.is_empty()).then(|| RangeTombstone {
                        start: r.start,
                        end: r.end.unwrap_or_else(|| t.end.clone()),
                        ts: t.ts,
                    })
                }));
                self.scan = Some(scan);
                continue;
            };
            match scan.next_round(&sst, &f.object).await? {
                Some(blocks) => {
                    self.blocks = blocks;
                    self.block = 0;
                    self.enter()?;
                    self.step()?;
                }
                None => self.next_file(),
            }
        }
        Ok(())
    }
}

/// A source for each chain of `view`, with its share of [`SCAN_BYTES`].
fn sources(view: &View) -> Vec<Source> {
    let bytes = |c: &Chain| c.files.iter().map(|f| view.meta(f).object_len).sum::<u64>();
    let all = view.chains().iter().map(bytes).sum::<u64>().max(1);
    let share = |c| (SCAN_BYTES as u128 * u128::from(bytes(c)) / u128::from(all)) as usize;
    let least = LEAST_BYTES.min(SCAN_BYTES / view.chains().len().max(1));
    let chains = view.chains().iter();
    chains
        .map(|c| Source {
            share: share(c).max(least),
            first: 1,
            ..Source::default()
        })
        .collect()
}

/// The order of the entries two sources are on. No two hold one version of a key.
fn compare(a: &Source, b: &Source) -> Ordering {
    cmp_entry(a.cur.key(), a.cur.ts(), b.cur.key(), b.cur.ts())
}

/// A scan of a view's live rows in a key range at a snapshot.
pub struct Cursor {
    view: Arc<View>,
    range: KeyRange,
    at: u64,
    sources: Vec<Source>,
    tombs: Vec<RangeTombstone>,
    /// Some tombstone or drop may hide a row.
    hides: bool,
    /// The sources on an entry, by it: the first is the one whose entry is next.
    order: Vec<usize>,
    /// They are in order, but for a step of the first. Not while a source is dry.
    ranked: bool,
    /// The key settled last, live or not: its older versions are skipped.
    settled: Vec<u8>,
    any: bool,
    /// The source the settled key came from, and whether its entry before this one had it: then
    /// the block's own prefix lengths tell a repeat without comparing keys.
    by: usize,
    fresh: bool,
    /// The sources gave back their blocks.
    away: bool,
    /// Entries passed since the last row that [`Cursor::advance`] stopped on, but for those of runs.
    dead: Dead,
}

impl std::fmt::Debug for Cursor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cursor")
            .field("view", &self.view)
            .field("range", &self.range)
            .field("at", &self.at)
            .finish_non_exhaustive()
    }
}

impl Cursor {
    /// The same scan, sure to go to its end: it begins with the largest reads.
    pub fn whole(mut self) -> Self {
        self.sources.iter_mut().for_each(|s| s.first = READ_BLOCKS);
        self
    }

    /// A scan of `range` at snapshot `ts`, before its first row. No request.
    pub fn new(view: Arc<View>, range: KeyRange, ts: Timestamp) -> Self {
        let at = view.read_ts(ts);
        let sources = if range.is_empty() {
            Vec::new()
        } else {
            sources(&view)
        };
        Cursor {
            at,
            sources,
            hides: !view.manifest().set.drops.is_empty(),
            view,
            range,
            tombs: Vec::new(),
            order: Vec::new(),
            ranked: false,
            settled: Vec::new(),
            any: false,
            by: 0,
            fresh: false,
            away: false,
            dead: Dead::default(),
        }
    }

    /// Whether [`Cursor::take_passed`] has any.
    #[inline]
    pub(crate) fn has_passed(&self) -> bool {
        self.dead.is_some()
    }

    /// How many entries that are no rows [`Cursor::advance`], which came to `at`, passed since the last
    /// row (deletes, what they hide and older versions), and the key of one of the first. None if they are too few for `trail`.
    #[inline]
    pub(crate) fn take_passed(&mut self, at: At, trail: &Trail) -> Option<(u64, &[u8])> {
        self.dead.take(&self.settled, at != At::Fill, trail)
    }

    /// The view scanned.
    pub fn view(&self) -> &Arc<View> {
        &self.view
    }

    /// Decoded bytes of the blocks held now: at most twice [`SCAN_BYTES`] (the shares by size
    /// and the least shares), and one block a chain where a block is larger than its share.
    pub fn held_bytes(&self) -> usize {
        let blocks = self.sources.iter().flat_map(|s| &s.blocks);
        blocks.map(|b| b.data.len()).sum()
    }

    /// The last key stepped to, live or not: nothing at or before it comes again.
    pub fn settled(&self) -> Option<&[u8]> {
        self.any.then_some(&*self.settled)
    }

    /// Gives back the blocks held, for a scan that waits for its caller's caller: it stays where it
    /// is, with nothing to lend until the next [`Cursor::fill`].
    pub fn pause(&mut self) {
        self.sources.iter_mut().for_each(Source::pause);
        self.away = true;
    }

    /// Whether it is paused, and [`Cursor::fill`] is to come before any other step.
    pub fn is_paused(&self) -> bool {
        self.away
    }

    /// Fetches the next blocks of every chain that ran out, and those given back.
    pub async fn fill(&mut self) -> Result<()> {
        let (view, range, at) = (&*self.view, &self.range, self.at);
        // A chain that is only away is on the entry it was on.
        self.ranked &= self.sources.iter().all(|s| s.state != State::Dry);
        let missing = self
            .sources
            .iter_mut()
            .enumerate()
            .filter(|(_, s)| matches!(s.state, State::Dry | State::Away))
            .map(|(i, s)| s.load(view, i, range, at));
        try_join_all(missing).await?;
        self.away = false;
        for s in &mut self.sources {
            self.tombs.append(&mut s.tombs);
        }
        self.hides |= !self.tombs.is_empty();
        Ok(())
    }

    /// Puts the sources in order; false when one is dry.
    fn rank(&mut self) -> bool {
        self.order.clear();
        for (i, s) in self.sources.iter().enumerate() {
            match s.state {
                State::Dry | State::Away => return false,
                State::Done => {}
                State::On => self.order.push(i),
            }
        }
        let sources = &self.sources;
        self.order
            .sort_unstable_by(|&a, &b| compare(&sources[a], &sources[b]));
        self.ranked = true;
        true
    }

    /// Steps past the entry the cursor is on and says whether the smallest is known.
    fn pass(&mut self) -> Result<bool> {
        if !self.ranked {
            return Ok(self.rank());
        }
        let Some((&t, others)) = self.order.split_first() else {
            return Ok(true);
        };
        self.sources[t].step()?;
        let s = &self.sources[t];
        match s.state {
            State::On => {
                let before = |&o: &usize| compare(&self.sources[o], s).is_lt();
                // Most often it stays the first.
                if others.first().is_some_and(before) {
                    let n = others.partition_point(before);
                    self.order[..=n].rotate_left(1);
                }
            }
            State::Dry | State::Away => self.ranked = false,
            State::Done => {
                self.order.remove(0);
            }
        }
        Ok(self.ranked)
    }

    /// Moves to the next live row.
    #[inline]
    pub fn advance(&mut self) -> Result<At> {
        if self.away {
            return Ok(At::Fill);
        }
        loop {
            if !self.pass()? {
                return Ok(At::Fill);
            }
            let Some(&t) = self.order.first() else {
                return Ok(At::End);
            };
            let s = &self.sources[t];
            let (key, ts) = (s.cur.key(), s.cur.ts());
            if ts > self.at {
                self.fresh = false;
                continue;
            }
            let repeat = match s.cur.repeats() {
                // Keys ascend in a source: a new one is past every one settled from it.
                Some(false) if self.any && self.by == t => false,
                Some(true) if self.fresh && self.by == t => true,
                _ => self.any && key == self.settled,
            };
            if repeat {
                self.fresh = self.by == t;
                self.dead.pass(&self.settled);
                continue;
            }
            (self.by, self.fresh) = (t, true);
            self.settled.clear();
            self.settled.extend_from_slice(key);
            self.any = true;
            if s.cur.kind() == Some(Kind::Put) && !(self.hides && self.hidden(key, ts)) {
                return Ok(At::Row);
            }
            self.dead.pass(&self.settled);
        }
    }

    /// Gives `row` the rows that follow the one the last [`Cursor::advance`] stopped on, as further
    /// steps would find them, each with the page its value lies in and where, until `row` says no
    /// more. It stops, too, before `until` and wherever a step is more than one within a block: at
    /// the block's end, where another chain's entry comes next, and at once if a tombstone may hide
    /// rows. The next [`Cursor::advance`] goes on from there.
    #[inline]
    pub fn run(
        &mut self,
        until: Option<&[u8]>,
        mut row: impl FnMut(Key<'_>, &Bytes, Range<usize>) -> bool,
    ) -> Result<()> {
        let (&[t, ..], true, false) = (&*self.order, self.ranked, self.hides) else {
            return Ok(());
        };
        // The source after `t` in the slice's other part.
        let (before, rest) = self.sources.split_at_mut(t);
        let (s, after) = rest.split_first_mut().expect("the source on top");
        let second = self.order.get(1).map(|&i| match i.checked_sub(t + 1) {
            Some(i) => after[i].cur.key(),
            None => before[i].cur.key(),
        });
        let b = &s.blocks[s.block];
        let end = s.want.end.as_deref().filter(|_| !b.within);
        let until = [until, second, end].into_iter().flatten();
        let until = until.min_by(|a, b| cmp_key(a, b));
        let mut settled = Settled {
            key: std::mem::take(&mut self.settled),
            fresh: self.fresh,
        };
        let r = s
            .cur
            .run(&b.data[..s.end], self.at, until, &mut settled, |k, v| {
                row(k, &b.data, v)
            });
        self.fresh = settled.fresh;
        if settled.fresh {
            settled.keep(s.cur.key());
        }
        self.settled = settled.key;
        r
    }

    /// True when a range tombstone or a drop hides `key`'s version at `ts`.
    fn hidden(&self, key: &[u8], ts: u64) -> bool {
        let set = &self.view.manifest().set;
        self.tombs.iter().any(|t| t.hides(key, ts))
            || (!set.drops.is_empty() && set.dropped(key, ts))
    }

    /// The key and value of the row the last [`Cursor::advance`] stopped on.
    ///
    /// # Panics
    ///
    /// If it did not stop on a row.
    #[inline]
    pub fn row(&self) -> (&[u8], &[u8]) {
        let (key, page, at) = self.lent();
        (key, &page[at])
    }

    /// [`Cursor::row`], as the page its value lies in and where.
    #[inline]
    pub fn lent(&self) -> (&[u8], &Bytes, Range<usize>) {
        let s = &self.sources[*self.order.first().expect("on a row")];
        (s.cur.key(), &s.blocks[s.block].data, s.cur.value())
    }
}
