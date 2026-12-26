//! A range scan over a view's files: a merge of its chains, one live row per key, that lends
//! rows out of the blocks it holds.
//!
//! Steps are synchronous; [`Cursor::advance`] says when a chain has run out of blocks and
//! [`Cursor::fill`] fetches for all that have, at once. A cursor starts with one block a chain
//! and doubles, so a scan stopped early reads little.

use std::ops::Range;
use std::sync::Arc;

use bytes::Bytes;
use futures_util::future::try_join_all;
use pscale_clock::Timestamp;
use pscale_sst::block::{Key, Settled};
use pscale_sst::entry::cmp_key;
use pscale_sst::{KeyRange, Kind, RangeTombstone, Result};

use crate::gone::{Dead, Trail};
use crate::view::View;

mod source;

use source::{Source, State, compare, sources};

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
    /// Where the scan ends for now.
    stop: Option<Vec<u8>>,
    /// It goes on from where `range` starts: the sources are behind that.
    behind: bool,
    /// Entries passed since the last row that [`Cursor::advance`] stopped on, but for those of runs.
    dead: Dead,
}

/// Tells the bucket what a scan did in vain.
impl Drop for Cursor {
    fn drop(&mut self) {
        let waste = self.view.waste();
        let (mut new, mut all) = (0, 0);
        for (c, s) in self.view.chains().iter().zip(&self.sources) {
            let looked = u64::from(s.looked);
            (new, all) = (new + looked * u64::from(c.new), all + looked);
            waste.passed(s.dead, c.max_ts);
        }
        waste.looked(new.saturating_sub(1), all.saturating_sub(1));
    }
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
            stop: None,
            behind: false,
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

    /// The scan ends before `stop`, until this is called with another: it goes on from there then, or
    /// from where [`Cursor::skip_to`] says. A row at or after it that the last step came to is given
    /// again.
    pub(crate) fn stop_at(&mut self, stop: Option<&[u8]>) {
        self.stop = stop.map(<[u8]>::to_vec);
    }

    /// The row the last [`Cursor::advance`] stopped on is still to come.
    pub(crate) fn give_again(&mut self) {
        (self.ranked, self.any, self.fresh) = (false, false, false);
    }

    /// Nothing before `key` is wanted any more: the scan goes on there, and asks for no block that
    /// lies before it.
    pub(crate) fn skip_to(&mut self, key: &[u8]) {
        self.range.start.clear();
        self.range.start.extend_from_slice(key);
        (self.behind, self.ranked, self.fresh) = (true, false, false);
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
            if std::mem::take(&mut self.behind) {
                let to = &self.range.start;
                self.sources.iter_mut().try_for_each(|s| s.go_to(to))?;
            }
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
            if let Some(stop) = &self.stop
                && cmp_key(key, stop).is_ge()
            {
                // The next step looks at it again.
                self.ranked = false;
                return Ok(At::End);
            }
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
                self.sources[self.by].dead += 1;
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
            self.sources[t].dead += 1;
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
        let until = [until, second, end, self.stop.as_deref()]
            .into_iter()
            .flatten();
        let until = until.min_by(|a, b| cmp_key(a, b));
        let mut settled = Settled {
            key: std::mem::take(&mut self.settled),
            fresh: self.fresh,
            passed: 0,
        };
        let r = s
            .cur
            .run(&b.data[..s.end], self.at, until, &mut settled, |k, v| {
                row(k, &b.data, v)
            });
        s.dead += settled.passed;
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

    /// The key of the row the last [`Cursor::advance`] stopped on, also while it is paused.
    pub(crate) fn row_key(&self) -> &[u8] {
        self.sources[*self.order.first().expect("on a row")]
            .cur
            .key()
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
