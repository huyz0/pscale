//! Range scans: which blocks to fetch, how to coalesce their ranges into few reads, and the
//! rounds that fetch them ([storage format](../../../docs/design/storage-format.md) §5,
//! [SST format](../../../docs/design/sst-format.md) §4).

use crate::bound::db_of;
use crate::crypt::SectionKind;
use crate::decode::section_decoder;
use crate::entry::{KeyRange, RangeTombstone, cmp_key};
use crate::error::{Error, Result};
use crate::index::{BlockRef, Handle, PartitionView};
use crate::meta::DbRow;
use crate::reader::{MAX_BLOCK, MAX_PARTITION, Sst, successor};
use crate::source::Sections;
use crate::sum::Sum;
use crate::zone::{ZonePred, may_match};
use std::collections::VecDeque;

/// The default gap below which adjacent ranges are read as one (pstore's `G*`).
pub const DEFAULT_GAP: u64 = 1536 * 1024;
/// The smallest and largest gap a scan accepts.
pub const GAP_BOUNDS: (u64, u64) = (64 * 1024, 4 * 1024 * 1024);
/// The largest single read.
pub const MAX_READ: u64 = 4 * 1024 * 1024;
/// The default reads in flight per round.
pub const DEFAULT_WINDOW: usize = 4;
/// The most reads in one round: a round holds at most this many × [`MAX_READ`] bytes.
pub const MAX_WINDOW: usize = 16;

/// Blocks per round from which a ramping scan reads its index partitions `window` at a time.
const FULL_RAMP: usize = 128;

/// What a scan wants from one SST.
#[derive(Clone, Debug)]
pub struct ScanSpec {
    /// The keys wanted.
    pub range: KeyRange,
    /// The snapshot: versions above it are invisible.
    pub read_ts: u64,
    /// Zone predicates the rows must satisfy (a conjunction).
    pub preds: Vec<ZonePred>,
    /// True when no older version of this SST's keys can exist outside it
    /// (`SstSet::has_older_overlap` is false, by timestamps and the fold's closed timestamp):
    /// only then may a zone map skip a block outright.
    pub no_older_overlap: bool,
    /// Coalescing gap, clamped to [`GAP_BOUNDS`].
    pub gap: u64,
    /// Reads per round, clamped to `1..=MAX_WINDOW`.
    pub window: usize,
    /// The most blocks one coalesced read holds: bounds a round's decoded bytes when blocks
    /// compress well (a compaction's input); unbounded by default.
    pub max_blocks: usize,
    /// The blocks in the first round; each round after it may hold twice the last, up to
    /// `window` reads of `max_blocks`. A scan a `LIMIT` may stop starts small, so a short one
    /// of a large table reads little. No ramp by default.
    pub first_blocks: usize,
    /// The most bytes a round decodes to, or one block where that is more: index entries say
    /// what each block decodes to. Unbounded by default.
    pub round_bytes: usize,
    /// Whether the caller adds up what it reads: then the scan holds each database's section against its
    /// hash, and [`Scan::sums`] tells what a database's entries are to add up to.
    pub sums: bool,
}

impl ScanSpec {
    /// A scan of `range` at `read_ts` with the default gap and window and no predicate.
    pub fn new(range: KeyRange, read_ts: u64) -> Self {
        ScanSpec {
            range,
            read_ts,
            preds: Vec::new(),
            no_older_overlap: false,
            gap: DEFAULT_GAP,
            window: DEFAULT_WINDOW,
            max_blocks: usize::MAX,
            first_blocks: usize::MAX,
            round_bytes: usize::MAX,
            sums: false,
        }
    }
}

/// How a scan treats a fetched block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Rows may match: read them.
    Read,
    /// No row matches the predicates, but the block's versions and deletes still shadow older
    /// data: merge its keys, emit none of its rows.
    KeysOnly,
}

/// A fetched, opened block: a page the caller drops before it yields.
#[derive(Clone, Debug)]
pub struct ScanBlock<P> {
    /// The block payload (see [`crate::block::Block::parse`]).
    pub data: P,
    /// How to treat it.
    pub action: Action,
    /// Every key of it is before the range's end, so its rows need no check against that.
    pub within: bool,
}

/// One coalesced read: its range and the blocks inside it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Read {
    /// Offset of the first byte.
    pub offset: u64,
    /// Bytes to read.
    pub len: u32,
    /// The blocks in the read: offset within it, length and action.
    pub blocks: Vec<(u32, u32, Action)>,
}

/// Decides whether to fetch a block of the scanned range, and how to treat it.
fn action(spec: &ScanSpec, b: &BlockRef<'_>) -> Result<Option<Action>> {
    if b.min_ts > spec.read_ts {
        return Ok(None); // every version is newer than the snapshot
    }
    Ok(
        if spec.preds.is_empty() || may_match(&b.zones()?, &spec.preds) {
            Some(Action::Read)
        } else if spec.no_older_overlap && !b.continues() {
            None
        } else {
            Some(Action::KeysOnly)
        },
    )
}

/// Coalesces block ranges (sorted by offset): adjacent ones whose gap is under `gap` share a
/// read, and no read exceeds [`MAX_READ`] unless one block does.
pub fn coalesce(blocks: &[(u64, u32, Action)], gap: u64) -> Vec<Read> {
    coalesce_capped(blocks, gap, usize::MAX)
}

/// [`coalesce`], with at most `max_blocks` blocks in one read.
pub fn coalesce_capped(blocks: &[(u64, u32, Action)], gap: u64, max_blocks: usize) -> Vec<Read> {
    let gap = gap.clamp(GAP_BOUNDS.0, GAP_BOUNDS.1);
    let mut out: Vec<Read> = Vec::new();
    for &(off, len, action) in blocks {
        let end = off + u64::from(len);
        if let Some(r) = out.last_mut() {
            let r_end = r.offset + u64::from(r.len);
            if off >= r_end
                && off - r_end < gap
                && end - r.offset <= MAX_READ
                && r.blocks.len() < max_blocks
            {
                r.blocks.push(((off - r.offset) as u32, len, action));
                r.len = (end - r.offset) as u32;
                continue;
            }
        }
        out.push(Read {
            offset: off,
            len,
            blocks: vec![(0, len, action)],
        });
    }
    out
}

/// One database's part of a scan: the index partitions not read yet and the blocks they and
/// the earlier ones named that no round has fetched.
#[derive(Debug)]
struct DbScan {
    row: usize,
    db: u64,
    parts: VecDeque<Handle>,
    blocks: Vec<(u64, u32, Action)>,
    /// Beside `blocks`: each one's decoded length, and [`ScanBlock::within`].
    more: Vec<(u32, bool)>,
    /// So many of the first are those of the last round, planned until the next in case they are
    /// given back.
    lent: usize,
    /// Of all its entries, if the range has them all.
    sum: Option<Sum>,
}

/// A scan of one SST in rounds of at most `window` reads, each round within one database.
/// Index partitions are read as the scan reaches them, so a scan stopped early reads neither
/// index nor data it did not need.
#[derive(Debug)]
pub struct Scan {
    spec: ScanSpec,
    dbs: VecDeque<DbScan>,
    /// The most blocks the next round holds.
    ramp: usize,
    /// Blocks given back ([`Scan::give_back`]) and not fetched again, and how many of them the
    /// next round holds at most.
    again: usize,
    slow: usize,
    tombstones: Vec<RangeTombstone>,
}

impl Scan {
    /// Plans the scan: for each database the range covers, opens its section, picks its index
    /// partitions overlapping the range and collects its tombstones. A small database's region
    /// page holds its partitions, so its blocks are planned here; a large one's partitions are
    /// read by [`Scan::next_round`]. A range outside the SST or its clip makes no read.
    pub async fn plan<S: Sections>(sst: &Sst<'_>, src: &S, spec: &ScanSpec) -> Result<Scan> {
        let mut spec = spec.clone();
        spec.window = spec.window.clamp(1, MAX_WINDOW);
        spec.max_blocks = spec.max_blocks.max(1);
        spec.range = spec.range.intersect(&sst.clip);
        let mut dbs = VecDeque::new();
        let mut tombstones = Vec::new();
        let from = db_of(&spec.range.start)
            .map_or(0, |id| sst.meta.dbs.partition_point(|row| row.db_id < id));
        for (ri, row) in sst.meta.dbs.iter().enumerate().skip(from) {
            let id = row.db_id.to_be_bytes();
            if spec.range.end.as_deref().is_some_and(|e| *e <= id[..]) {
                break;
            }
            let db_range = KeyRange {
                start: id.to_vec(),
                end: successor(&id),
            };
            if !spec.range.meets(&db_range) {
                continue;
            }
            let opened = sst.section(src, row).await?;
            let view = opened.view()?;
            if spec.sums {
                view.check()?;
            }
            if row.has_tombstones() {
                tombstones.extend(view.tombstones_meeting(&spec.range)?);
            }
            let (min, max) = view.key_range()?;
            if view.entries() == 0 || !spec.range.meets_closed(min, max) {
                continue;
            }
            let mut db = DbScan {
                row: ri,
                db: row.db_id,
                parts: VecDeque::new(),
                blocks: Vec::new(),
                more: Vec::new(),
                lent: 0,
                sum: None,
            };
            if spec.sums && spec.range.contains(min) && spec.range.contains(max) {
                db.sum = Some(view.sum()?);
            }
            if let Some(f) = view.find_index(&spec.range.start, u64::MAX)? {
                for i in f..view.index_len() {
                    let (last, _, h) = view.index(i)?;
                    db.parts.push_back(h);
                    if spec.range.end.as_deref().is_some_and(|e| last >= e) {
                        break;
                    }
                }
            }
            if let Some(region) = opened.region()? {
                while let Some(h) = db.parts.pop_front() {
                    let part = region.get(h.offset)?;
                    db.add_partition(&spec, row, part)?;
                }
            }
            dbs.push_back(db);
        }
        Ok(Scan {
            ramp: spec.first_blocks.max(1),
            again: 0,
            slow: 0,
            spec,
            dbs,
            tombstones,
        })
    }

    /// The range tombstones of the databases the scan touches that meet its range, unclipped:
    /// the merge applies them across every SST.
    pub fn tombstones(&self) -> &[RangeTombstone] {
        &self.tombstones
    }

    /// The coalesced reads planned and still to do: those of the index partitions read so far.
    pub fn reads(&self) -> Vec<Read> {
        self.dbs
            .iter()
            .flat_map(|d| coalesce_capped(&d.blocks[d.lent..], self.spec.gap, self.spec.max_blocks))
            .collect()
    }

    /// The databases that are still to be read, that of the last round first, and of each the sum of all its
    /// entries, if the range has them all and [`ScanSpec::sums`] asked for it.
    pub fn sums(&self) -> impl Iterator<Item = (u64, Option<Sum>)> + '_ {
        self.dbs.iter().map(|db| (db.db, db.sum))
    }

    /// How many blocks the next round may hold: a scan of what follows that is planned anew begins
    /// with as many ([`ScanSpec::first_blocks`]).
    pub fn next_blocks(&self) -> usize {
        self.ramp
    }

    /// Takes back the blocks of the last round but for its first `used`, for a caller that drops them
    /// and goes on later: the next rounds give them again, one at first and then twice as many each
    /// time. They were read a moment ago, so most often the cache has them. The rounds after are
    /// those there would have been, so that no other block is asked for in smaller reads.
    pub fn give_back(&mut self, used: usize) {
        if let Some(db) = self.dbs.front_mut() {
            db.used(used);
            // Some of an earlier time may follow them.
            (self.again, self.slow) = (self.again + std::mem::take(&mut db.lent), 1);
        }
    }

    /// Fetches the next round: up to `window` reads of one database in one call, after the
    /// index partitions it needs. `None` when done.
    pub async fn next_round<S: Sections>(
        &mut self,
        sst: &Sst<'_>,
        src: &S,
    ) -> Result<Option<Vec<ScanBlock<S::Page>>>> {
        let window = self.spec.window;
        loop {
            let Some(db) = self.dbs.front_mut() else {
                return Ok(None);
            };
            db.used(db.lent);
            let row = &sst.meta.dbs[db.row];
            let most = match self.again {
                0 => self.ramp,
                n => n.min(self.slow),
            };
            let mut decoded = 0usize;
            let fits = db.more.iter().take(most).take_while(|b| {
                decoded = decoded.saturating_add(b.0 as usize);
                decoded <= self.spec.round_bytes
            });
            let known = fits.count().max(1).min(db.blocks.len());
            let mut reads =
                coalesce_capped(&db.blocks[..known], self.spec.gap, self.spec.max_blocks);
            // The last read may grow with the next partition's blocks: read that first, unless
            // the round is full as it is.
            let short = known == db.blocks.len() && known < most;
            if short && reads.len() <= window && !db.parts.is_empty() {
                let batch = if self.ramp >= FULL_RAMP { window } else { 1 };
                let n = batch.min(db.parts.len());
                let chunk: Vec<Handle> = db.parts.iter().take(n).copied().collect();
                let dec =
                    section_decoder(sst.meta, row, sst.keys, SectionKind::Index, MAX_PARTITION);
                let pages = src.pages(row.db_id, &chunk, &dec).await?;
                for p in pages {
                    db.add_partition(&self.spec, row, p.as_ref())?;
                }
                db.parts.drain(..n);
                continue;
            }
            if reads.is_empty() {
                self.dbs.pop_front();
                continue;
            }
            reads.truncate(window);
            let mut handles = Vec::new();
            let mut actions = Vec::new();
            for r in &reads {
                for &(off, len, action) in &r.blocks {
                    handles.push(Handle {
                        offset: r.offset + u64::from(off),
                        len,
                    });
                    actions.push(action);
                }
            }
            let dec = section_decoder(sst.meta, row, sst.keys, SectionKind::Block, MAX_BLOCK);
            let pages = src.pages(row.db_id, &handles, &dec).await?;
            let mut sizes = pages.iter().zip(&db.more);
            if sizes.any(|(p, m)| p.as_ref().len() != m.0 as usize) {
                return Err(Error::Corrupt("block size"));
            }
            db.lent = handles.len();
            match self.again {
                0 => self.ramp = self.ramp.saturating_mul(2),
                n => (self.again, self.slow) = (n - handles.len(), self.slow.saturating_mul(2)),
            }
            return Ok(Some(
                pages
                    .into_iter()
                    .zip(actions)
                    .zip(&db.more)
                    .map(|((data, action), &(_, within))| ScanBlock {
                        data,
                        action,
                        within,
                    })
                    .collect(),
            ));
        }
    }
}

impl DbScan {
    /// Forgets the first `n` blocks: they were read.
    fn used(&mut self, n: usize) {
        self.blocks.drain(..n);
        self.more.drain(..n);
        self.lent -= n;
    }

    /// Adds the blocks of one index partition that the scan wants. Entries outside the range are
    /// not looked at: a short range of a large table wants one or two of hundreds.
    fn add_partition(&mut self, spec: &ScanSpec, row: &DbRow, buf: &[u8]) -> Result<()> {
        let view = PartitionView::open(buf)?;
        let end = spec.range.end.as_deref();
        let from = view.find(&spec.range.start, u64::MAX)?;
        for i in from.unwrap_or(view.len())..view.len() {
            let b = view.block(i, row.data_start, row.data_end)?;
            let within = end.is_none_or(|e| cmp_key(b.last_key, e).is_lt());
            if let Some(action) = action(spec, &b)? {
                self.blocks.push((b.handle.offset, b.handle.len, action));
                self.more.push((b.size, within));
            }
            // Blocks after the first whose last key reaches the end hold no key in range, nor do
            // those after one whose last key is the last before the end.
            let before_end = |e: &[u8]| e.split_last() == Some((&0, b.last_key));
            if !within || !b.continues() && end.is_some_and(before_end) {
                break;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
