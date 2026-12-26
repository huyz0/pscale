//! One chain's place in a scan.

use std::cmp::Ordering;

use bytes::Bytes;
use pscale_sst::block::{BlockCursor, prefetch_block};
use pscale_sst::entry::{cmp_entry, cmp_key};
use pscale_sst::scan::{Scan, ScanBlock, ScanSpec};
use pscale_sst::{KeyRange, RangeTombstone, Result};

use super::{LEAST_BYTES, READ_BLOCKS, SCAN_BYTES, WINDOW};
use crate::view::{Chain, View};

/// A chain's position.
#[derive(Default)]
pub(super) struct Source {
    /// The decoded bytes a round of its reads aims at.
    share: usize,
    /// The blocks of a file's first round.
    pub(super) first: usize,
    /// Range tombstones of the files opened, until the cursor takes them. Kept here, so that a
    /// fill that failed or was given up loses none.
    pub(super) tombs: Vec<RangeTombstone>,
    /// The chain's file being read, and the keys wanted from it: its blocks may hold others.
    file: usize,
    pub(super) want: KeyRange,
    scan: Option<Scan>,
    /// The rest of the file is to be planned anew, its first round of so many blocks.
    again: Option<usize>,
    pub(super) blocks: Vec<ScanBlock<Bytes>>,
    pub(super) block: usize,
    /// Where the current block's entries end.
    pub(super) end: usize,
    pub(super) cur: BlockCursor,
    past_start: bool,
    pub(super) state: State,
    /// It has something of the range.
    pub(super) looked: bool,
    /// Dead entries passed that its entries hide, or are.
    pub(super) dead: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum State {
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
    pub(super) fn step(&mut self) -> Result<()> {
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

    /// Moves to the first entry at or after `to`, or runs dry if no block it holds has one: then it
    /// asks for none of those in between, and for as many at once as it would have without.
    pub(super) fn go_to(&mut self, to: &[u8]) -> Result<()> {
        match self.state {
            State::Done => return Ok(()),
            State::On | State::Away if cmp_key(self.cur.key(), to).is_ge() => return Ok(()),
            _ if self.scan.is_none() => return Ok(()),
            _ => {}
        }
        self.want.start.clear();
        self.want.start.extend_from_slice(to);
        self.past_start = false;
        if self.state == State::On {
            // Into the last block that begins before `to`: the one after may begin with older
            // versions of it.
            let mut first = BlockCursor::new();
            let (mut lo, mut hi) = (self.block + 1, self.blocks.len());
            while lo < hi {
                let mid = lo.midpoint(hi);
                let page = &self.blocks[mid].data;
                let end = first.enter(page, None)?;
                first.advance(&page[..end])?;
                match cmp_key(first.key(), to).is_lt() {
                    true => lo = mid + 1,
                    false => hi = mid,
                }
            }
            self.block = lo - 1;
            self.enter()?;
            self.step()?;
        }
        if self.state != State::On
            && let Some(scan) = self.scan.take()
        {
            self.again = Some(scan.next_blocks());
            self.blocks.clear();
            self.block = 0;
            self.state = State::Dry;
        }
        Ok(())
    }

    /// Gives back its blocks, and stays where it is.
    pub(super) fn pause(&mut self) {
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
    pub(super) async fn load(
        &mut self,
        view: &View,
        chain: usize,
        range: &KeyRange,
        at: u64,
    ) -> Result<()> {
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
                    self.again = None;
                    continue;
                }
                self.looked = true;
                self.want = clipped.clone();
                let mut spec = ScanSpec::new(clipped, at);
                (spec.window, spec.max_blocks) = (WINDOW, READ_BLOCKS);
                (spec.first_blocks, spec.round_bytes) =
                    (self.again.unwrap_or(self.first), self.share);
                let scan = Scan::plan(&sst, &f.object, &spec).await?;
                if self.again.is_none() {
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
                }
                self.scan = Some(scan);
                self.again = None;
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
pub(super) fn sources(view: &View) -> Vec<Source> {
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
pub(super) fn compare(a: &Source, b: &Source) -> Ordering {
    cmp_entry(a.cur.key(), a.cur.ts(), b.cur.key(), b.cur.ts())
}
