//! Range scans: which blocks to fetch, how to coalesce their ranges into few reads, and the
//! rounds that fetch them ([storage format](../../../docs/design/storage-format.md) §5,
//! [SST format](../../../docs/design/sst-format.md) §4).

use crate::entry::KeyRange;
use crate::error::{Error, Result};
use crate::index::{self, BlockMeta};
use crate::meta::HEADER_LEN;
use crate::read::RangeRead;
use crate::reader::{MAX_BLOCK, MAX_PARTITION, Sst, open_bytes};
use crate::zone::{ZonePred, may_match};
use bytes::Bytes;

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
    /// True when no older SST in the bucket overlaps this one's keys (`SstSet::has_older_overlap`
    /// is false): only then may a zone map skip a block outright.
    pub no_older_overlap: bool,
    /// Coalescing gap, clamped to [`GAP_BOUNDS`].
    pub gap: u64,
    /// Reads per round, clamped to `1..=MAX_WINDOW`.
    pub window: usize,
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

/// A fetched, checked and decompressed block.
#[derive(Clone, Debug)]
pub struct ScanBlock {
    /// The block payload (see [`crate::block::Block::parse`]).
    pub data: Bytes,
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
    let gap = gap.clamp(GAP_BOUNDS.0, GAP_BOUNDS.1);
    let mut out: Vec<Read> = Vec::new();
    for &(off, len, action) in blocks {
        let end = off + u64::from(len);
        if let Some(r) = out.last_mut() {
            let r_end = r.offset + u64::from(r.len);
            if off >= r_end && off - r_end < gap && end - r.offset <= MAX_READ {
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

/// A scan of one SST in rounds of at most `window` reads.
#[derive(Debug)]
pub struct Scan {
    reads: Vec<Read>,
    next: usize,
    window: usize,
}

impl Scan {
    /// Plans the scan: one round reads the index partitions overlapping the range (in windows),
    /// then the data reads are coalesced. A range outside the SST or its clip makes no read.
    pub async fn plan<R: RangeRead>(sst: &Sst<'_>, src: &R, spec: &ScanSpec) -> Result<Scan> {
        let window = spec.window.clamp(1, MAX_WINDOW);
        let range = spec.range.intersect(&sst.clip);
        let m = sst.meta;
        let mut reads = Vec::new();
        if m.has_entries() && range.meets_closed(&m.min_key, &m.max_key) {
            let first = index::find_fence(&m.index, &range.start, u64::MAX, |p| {
                (p.last_key.as_slice(), p.last_ts)
            });
            let parts: Vec<_> = match first {
                None => Vec::new(),
                Some(f) => {
                    let mut v = Vec::new();
                    for p in &m.index[f..] {
                        v.push(p.handle);
                        if range
                            .end
                            .as_deref()
                            .is_some_and(|e| p.last_key.as_slice() >= e)
                        {
                            break;
                        }
                    }
                    v
                }
            };
            let mut wanted = Vec::new();
            for chunk in parts.chunks(window) {
                let ranges: Vec<_> = chunk.iter().map(|h| (h.offset, h.len)).collect();
                let got = src
                    .read_ranges(&ranges)
                    .await
                    .map_err(|e| Error::Read(Box::new(e)))?;
                for (h, b) in chunk.iter().zip(got) {
                    if b.len() != h.len as usize {
                        return Err(Error::Corrupt("short range read"));
                    }
                    let blocks = index::decode_partition(
                        &open_bytes(&b, MAX_PARTITION)?,
                        HEADER_LEN as u64,
                        m.data_end(),
                    )?;
                    let lo = index::find_fence(&blocks, &range.start, u64::MAX, |b: &BlockMeta| {
                        (b.last_key.as_slice(), b.last_ts)
                    })
                    .unwrap_or(blocks.len());
                    let mut hi = blocks.len();
                    if let Some(e) = range.end.as_deref() {
                        // Blocks after the first whose last key reaches the end hold no key in range.
                        if let Some(i) =
                            blocks[lo..].iter().position(|b| b.last_key.as_slice() >= e)
                        {
                            hi = lo + i + 1;
                        }
                    }
                    for (i, action) in plan_blocks(spec, &blocks[lo..hi]) {
                        let h = blocks[lo + i].handle;
                        wanted.push((h.offset, h.len, action));
                    }
                }
            }
            reads = coalesce(&wanted, spec.gap);
        }
        Ok(Scan {
            reads,
            next: 0,
            window,
        })
    }

    /// The coalesced reads still to do.
    pub fn reads(&self) -> &[Read] {
        &self.reads[self.next..]
    }

    /// Fetches the next round: up to `window` reads in one call. `None` when done.
    pub async fn next_round<R: RangeRead>(&mut self, src: &R) -> Result<Option<Vec<ScanBlock>>> {
        if self.next == self.reads.len() {
            return Ok(None);
        }
        let end = (self.next + self.window).min(self.reads.len());
        let round = &self.reads[self.next..end];
        let ranges: Vec<_> = round.iter().map(|r| (r.offset, r.len)).collect();
        let got = src
            .read_ranges(&ranges)
            .await
            .map_err(|e| Error::Read(Box::new(e)))?;
        let mut out = Vec::new();
        for (r, b) in round.iter().zip(got) {
            if b.len() != r.len as usize {
                return Err(Error::Corrupt("short range read"));
            }
            for &(off, len, action) in &r.blocks {
                let env = b.slice(off as usize..(off + len) as usize);
                out.push(ScanBlock {
                    data: open_bytes(&env, MAX_BLOCK)?,
                    action,
                });
            }
        }
        self.next = end;
        Ok(Some(out))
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
        let meta = crate::meta::SstMeta {
            object_len: 52,
            entries: 0,
            data_bytes: 0,
            min_key: vec![],
            max_key: vec![],
            min_ts: 0,
            max_ts: 0,
            codec: crate::codec::Codec::None,
            boundary_len: 0,
            prefix_lens: vec![],
            zone_cols: vec![],
            index: vec![],
            filters: vec![],
            tombstones: vec![],
        };
        let obj = crate::read::MemObject(Bytes::new());
        let scan = pollster::block_on(Scan::plan(&Sst::new(&meta), &obj, &spec)).unwrap();
        assert_eq!(scan.window, MAX_WINDOW);
        assert!(scan.reads().is_empty());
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
