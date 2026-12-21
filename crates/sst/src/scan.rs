//! Range scans: which blocks to fetch, how to coalesce their ranges into few reads, and the
//! rounds that fetch them ([storage format](../../../docs/design/storage-format.md) §5,
//! [SST format](../../../docs/design/sst-format.md) §4).

use crate::crypt::SectionKind;
use crate::decode::section_decoder;
use crate::entry::{KeyRange, RangeTombstone};
use crate::error::Result;
use crate::index::{self, BlockMeta, Handle};
use crate::reader::{MAX_BLOCK, MAX_PARTITION, Sst, successor};
use crate::source::Sections;
use crate::zone::{ZonePred, may_match};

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

/// Decides, per block of the scanned range, whether to fetch it and how to treat it.
pub fn plan_blocks(spec: &ScanSpec, blocks: &[BlockMeta]) -> Vec<(usize, Action)> {
    let mut out = Vec::new();
    for (i, b) in blocks.iter().enumerate() {
        if b.min_ts > spec.read_ts {
            continue; // every version is newer than the snapshot
        }
        if may_match(&b.zones, &spec.preds) {
            out.push((i, Action::Read));
        } else if !(spec.no_older_overlap && !b.continues()) {
            out.push((i, Action::KeysOnly));
        }
    }
    out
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

/// One round: up to `window` coalesced reads of one database's blocks.
#[derive(Debug)]
struct Round {
    row: usize,
    reads: Vec<Read>,
}

/// A scan of one SST in rounds of at most `window` reads, each round within one database.
#[derive(Debug)]
pub struct Scan {
    rounds: Vec<Round>,
    next: usize,
    window: usize,
    tombstones: Vec<RangeTombstone>,
}

impl Scan {
    /// Plans the scan: for each database the range covers, its section, then its index
    /// partitions overlapping the range (from its region page when small, else in rounds of
    /// `window`), then the data reads, coalesced. A range outside the SST or its clip makes no
    /// read.
    pub async fn plan<S: Sections>(sst: &Sst<'_>, src: &S, spec: &ScanSpec) -> Result<Scan> {
        let window = spec.window.clamp(1, MAX_WINDOW);
        let range = spec.range.intersect(&sst.clip);
        let mut rounds = Vec::new();
        let mut tombstones = Vec::new();
        for (ri, row) in sst.meta.dbs.iter().enumerate() {
            let id = row.db_id.to_be_bytes();
            let db_range = KeyRange {
                start: id.to_vec(),
                end: successor(&id),
            };
            if !range.meets(&db_range) {
                continue;
            }
            let opened = sst.section(src, row).await?;
            let view = opened.view()?;
            if row.has_tombstones() {
                tombstones.extend(view.tombstones_meeting(&range)?);
            }
            let (min, max) = view.key_range()?;
            if view.entries() == 0 || !range.meets_closed(min, max) {
                continue;
            }
            let mut parts: Vec<Handle> = Vec::new();
            if let Some(f) = view.find_index(&range.start, u64::MAX)? {
                for i in f..view.index_len() {
                    let (last, _, h) = view.index(i)?;
                    parts.push(h);
                    if range.end.as_deref().is_some_and(|e| last >= e) {
                        break;
                    }
                }
            }
            let mut wanted = Vec::new();
            let mut plan_part = |buf: &[u8]| -> Result<()> {
                let blocks = index::decode_partition(buf, row.data_start, row.data_end)?;
                let lo = index::find_fence(&blocks, &range.start, u64::MAX, |b: &BlockMeta| {
                    (b.last_key.as_slice(), b.last_ts)
                })
                .unwrap_or(blocks.len());
                let mut hi = blocks.len();
                if let Some(e) = range.end.as_deref() {
                    // Blocks after the first whose last key reaches the end hold no key in range.
                    if let Some(i) = blocks[lo..].iter().position(|b| b.last_key.as_slice() >= e) {
                        hi = lo + i + 1;
                    }
                }
                for (i, action) in plan_blocks(spec, &blocks[lo..hi]) {
                    let h = blocks[lo + i].handle;
                    wanted.push((h.offset, h.len, action));
                }
                Ok(())
            };
            match opened.region()? {
                Some(view) => {
                    for h in &parts {
                        plan_part(view.get(h.offset).ok_or(crate::error::Error::Corrupt(
                            "partition missing from its region",
                        ))?)?;
                    }
                }
                None => {
                    let dec =
                        section_decoder(sst.meta, row, sst.keys, SectionKind::Index, MAX_PARTITION);
                    for chunk in parts.chunks(window) {
                        for p in src.pages(row.db_id, chunk, &dec).await? {
                            plan_part(p.as_ref())?;
                        }
                    }
                }
            }
            let reads = coalesce_capped(&wanted, spec.gap, spec.max_blocks.max(1));
            let mut it = reads.into_iter().peekable();
            while it.peek().is_some() {
                rounds.push(Round {
                    row: ri,
                    reads: it.by_ref().take(window).collect(),
                });
            }
        }
        Ok(Scan {
            rounds,
            next: 0,
            window,
            tombstones,
        })
    }

    /// The range tombstones of the databases the scan touches that meet its range, unclipped:
    /// the merge applies them across every SST.
    pub fn tombstones(&self) -> &[RangeTombstone] {
        &self.tombstones
    }

    /// The coalesced reads still to do.
    pub fn reads(&self) -> Vec<&Read> {
        self.rounds[self.next..]
            .iter()
            .flat_map(|r| r.reads.iter())
            .collect()
    }

    /// Fetches the next round: up to `window` reads of one database in one call. `None` when
    /// done.
    pub async fn next_round<S: Sections>(
        &mut self,
        sst: &Sst<'_>,
        src: &S,
    ) -> Result<Option<Vec<ScanBlock<S::Page>>>> {
        let Some(round) = self.rounds.get(self.next) else {
            return Ok(None);
        };
        debug_assert!(round.reads.len() <= self.window);
        let row = &sst.meta.dbs[round.row];
        let mut handles = Vec::new();
        let mut actions = Vec::new();
        for r in &round.reads {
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
        self.next += 1;
        Ok(Some(
            pages
                .into_iter()
                .zip(actions)
                .map(|(data, action)| ScanBlock { data, action })
                .collect(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::Handle;
    use crate::zone::{Zone, ZoneTest};
    use std::ops::Bound;

    #[test]
    fn coalescing_merges_small_gaps_and_caps_reads() {
        let k = 1024u64;
        let blocks = [
            (0, 32 * 1024, Action::Read),
            (40 * k, 32 * 1024, Action::Read),
            (10_000 * k, 32 * 1024, Action::KeysOnly),
        ];
        let r = coalesce(&blocks, 0);
        assert_eq!(r.len(), 2, "the gap is clamped up to 64 KiB");
        assert_eq!(r[0].len, 72 * 1024);
        assert_eq!(r[0].blocks[1], (40 * 1024, 32 * 1024, Action::Read));
        assert_eq!(
            coalesce(&blocks, u64::MAX).len(),
            2,
            "clamped down to 4 MiB"
        );
        let run: Vec<_> = (0..300u64)
            .map(|i| (i * 32 * k, 32 * 1024u32, Action::Read))
            .collect();
        let capped = coalesce_capped(&run, DEFAULT_GAP, 3);
        assert!(capped.iter().all(|r| r.blocks.len() <= 3));
        assert_eq!(
            capped.iter().map(|r| r.blocks.len()).sum::<usize>(),
            run.len()
        );
        let r = coalesce(&run, DEFAULT_GAP);
        assert!(r.iter().all(|r| u64::from(r.len) <= MAX_READ));
        assert_eq!(r.len(), 3);
    }

    fn block(min_ts: u64, flags: u8, lo: &[u8], hi: &[u8]) -> BlockMeta {
        let mut z = Zone::new(1);
        z.observe(Some(lo));
        z.observe(Some(hi));
        BlockMeta {
            last_key: b"k".to_vec(),
            last_ts: 1,
            handle: Handle::default(),
            entries: 2,
            min_ts,
            max_ts: min_ts,
            flags,
            zones: vec![z],
        }
    }

    #[test]
    fn windows_are_clamped() {
        let mut spec = ScanSpec::new(KeyRange::all(), 1);
        spec.window = 1_000;
        let keys = crate::testkit::TestKeys::new();
        let mut w = crate::SstWriter::new(
            Vec::new(),
            crate::WriterOptions::default(),
            crate::zone::NoZones,
            1,
            &keys,
        )
        .unwrap();
        let mut k = 1u64.to_be_bytes().to_vec();
        k.push(1);
        w.add(crate::EntryRef {
            key: &k,
            ts: 1,
            kind: crate::Kind::Put,
            value: b"v",
        })
        .unwrap();
        let (meta, bytes) = w.finish().unwrap();
        let obj = crate::source::Uncached(crate::read::MemObject(bytes::Bytes::from(bytes)));
        let sst = Sst::new(&meta, &keys);
        let mut scan = pollster::block_on(Scan::plan(&sst, &obj, &spec)).unwrap();
        assert_eq!(scan.window, MAX_WINDOW);
        assert_eq!(scan.reads().len(), 1);
        let round = pollster::block_on(scan.next_round(&sst, &obj))
            .unwrap()
            .unwrap();
        assert_eq!(round.len(), 1);
        assert!(
            pollster::block_on(scan.next_round(&sst, &obj))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn plan_skips_only_what_mvcc_allows() {
        let pred = ZonePred {
            col: 1,
            test: ZoneTest::Range(Bound::Included(b"m".to_vec()), Bound::Unbounded),
        };
        let blocks = [
            block(5, 0, b"a", b"c"),
            block(5, 1, b"a", b"c"),
            block(50, 0, b"x", b"z"),
            block(5, 0, b"n", b"p"),
        ];
        let mut spec = ScanSpec::new(KeyRange::all(), 10);
        spec.preds = vec![pred];
        assert_eq!(
            plan_blocks(&spec, &blocks),
            vec![
                (0, Action::KeysOnly),
                (1, Action::KeysOnly),
                (3, Action::Read)
            ]
        );
        spec.no_older_overlap = true;
        assert_eq!(
            plan_blocks(&spec, &blocks),
            vec![(1, Action::KeysOnly), (3, Action::Read)]
        );
    }
}
