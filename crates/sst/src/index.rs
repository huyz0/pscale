//! Index partitions: one entry per data block, with its fence, handle, timestamp range and zone
//! maps ([SST format](../../../docs/design/sst-format.md) §4).

use crate::codec::{Cursor, put_bytes, put_varint};
use crate::entry::{MAX_KEY, cmp_entry};
use crate::error::{Error, Result};
use crate::reader::MAX_BLOCK;
use crate::zone::{MAX_ZONE_COLUMNS, Zone};
use std::cmp::Ordering;

/// Where a section lives in the object: offset and length of its whole envelope.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Handle {
    /// Byte offset in the object.
    pub offset: u64,
    /// Length in bytes, envelope included.
    pub len: u32,
}

impl Handle {
    /// Appends `offset ‖ len`.
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.offset.to_le_bytes());
        out.extend_from_slice(&self.len.to_le_bytes());
    }

    /// Decodes `offset ‖ len`.
    pub fn decode(c: &mut Cursor<'_>) -> Result<Self> {
        Ok(Handle {
            offset: c.u64()?,
            len: c.u32()?,
        })
    }

    /// The first byte after the section.
    pub fn end(&self) -> u64 {
        self.offset.saturating_add(u64::from(self.len))
    }

    /// Itself, if the section lies in `[lo, hi)` and is not empty; decoded handles are checked
    /// before any arithmetic on them.
    pub fn within(self, lo: u64, hi: u64) -> Result<Self> {
        let end = self.offset.checked_add(u64::from(self.len));
        if self.offset >= lo && self.len > 0 && end.is_some_and(|e| e <= hi) {
            Ok(self)
        } else {
            Err(Error::Corrupt("section handle out of bounds"))
        }
    }
}

/// Set when the block's last user key has more versions in the next block.
pub const FLAG_CONTINUES: u8 = 1;

/// One data block's entry in its index partition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockMeta {
    /// The block's last user key.
    pub last_key: Vec<u8>,
    /// The timestamp of the block's last entry.
    pub last_ts: u64,
    /// Where the block is.
    pub handle: Handle,
    /// The block's length once opened and decompressed: a scan sizes its rounds by it.
    pub size: u32,
    /// Entries in the block.
    pub entries: u32,
    /// The smallest commit timestamp in the block.
    pub min_ts: u64,
    /// The largest commit timestamp in the block.
    pub max_ts: u64,
    /// [`FLAG_CONTINUES`] or 0.
    pub flags: u8,
    /// One zone per mapped column.
    pub zones: Vec<Zone>,
}

impl BlockMeta {
    /// True when the block's last key continues into the next block.
    pub fn continues(&self) -> bool {
        self.flags & FLAG_CONTINUES != 0
    }

    /// Appends the entry's encoding.
    pub fn encode(&self, out: &mut Vec<u8>) {
        put_bytes(out, &self.last_key);
        out.extend_from_slice(&self.last_ts.to_le_bytes());
        self.handle.encode(out);
        out.extend_from_slice(&self.size.to_le_bytes());
        out.extend_from_slice(&self.entries.to_le_bytes());
        out.extend_from_slice(&self.min_ts.to_le_bytes());
        out.extend_from_slice(&self.max_ts.to_le_bytes());
        out.push(self.flags);
        out.push(self.zones.len() as u8);
        for z in &self.zones {
            z.encode(out);
        }
    }

    /// Decodes one entry.
    pub fn decode(c: &mut Cursor<'_>) -> Result<Self> {
        let last_key = c.bytes(MAX_KEY)?.to_vec();
        let last_ts = c.u64()?;
        let handle = Handle::decode(c)?;
        let size = c.u32()?;
        let entries = c.u32()?;
        let min_ts = c.u64()?;
        let max_ts = c.u64()?;
        let flags = c.u8()?;
        let nz = usize::from(c.u8()?);
        if nz > MAX_ZONE_COLUMNS
            || flags & !FLAG_CONTINUES != 0
            || min_ts > max_ts
            || size as usize > MAX_BLOCK
        {
            return Err(Error::Corrupt("index entry"));
        }
        let zones = (0..nz)
            .map(|_| Zone::decode(c))
            .collect::<Result<Vec<_>>>()?;
        Ok(BlockMeta {
            last_key,
            last_ts,
            handle,
            size,
            entries,
            min_ts,
            max_ts,
            flags,
            zones,
        })
    }
}

/// The smallest encoded `BlockMeta`: a one-byte key length and the fixed fields.
const MIN_ENTRY: usize = 1 + 8 + 12 + 4 + 4 + 8 + 8 + 1 + 1;

/// Encodes a partition: `count ‖ entries ‖ offsets`, where `offsets` is one u32 per entry, the
/// entry's position from the start of the payload, so a lookup binary-searches the fences
/// without decoding the partition.
pub fn encode_partition(blocks: &[BlockMeta], out: &mut Vec<u8>) {
    let start = out.len();
    put_varint(out, blocks.len() as u64);
    let mut offsets = Vec::with_capacity(blocks.len());
    for b in blocks {
        offsets.push((out.len() - start) as u32);
        b.encode(out);
    }
    for o in offsets {
        out.extend_from_slice(&o.to_le_bytes());
    }
}

/// A partition, borrowed: fences and handles are read in place.
#[derive(Clone, Copy, Debug)]
pub struct PartitionView<'a> {
    buf: &'a [u8],
    /// Where the first entry starts.
    head: usize,
    n: usize,
    offsets: &'a [u8],
}

impl<'a> PartitionView<'a> {
    /// Checks the count and the offset array.
    pub fn parse(buf: &'a [u8]) -> Result<Self> {
        let view = Self::open(buf)?;
        view.check_offsets()?;
        Ok(view)
    }

    /// Checks the count only, for a lookup: it follows few offsets, each checked as it is read,
    /// and the page's seal vouches for the rest. Walking the array cost more than the search.
    pub fn open(buf: &'a [u8]) -> Result<Self> {
        let mut c = Cursor::new(buf);
        let n = c.len(buf.len() / (MIN_ENTRY + 4))?;
        let head = c.pos();
        let entries_end = buf.len().checked_sub(4 * n);
        let Some(entries_end) = entries_end.filter(|&e| e >= head) else {
            return Err(Error::Corrupt("index offsets"));
        };
        Ok(PartitionView {
            buf: &buf[..entries_end],
            head,
            n,
            offsets: &buf[entries_end..],
        })
    }

    /// Checks that the entries lie one after another from the count on.
    fn check_offsets(&self) -> Result<()> {
        let mut prev = 0usize;
        for i in 0..self.n {
            let o = self.offset(i);
            if (i == 0 && o != self.head)
                || (i > 0 && o < prev + MIN_ENTRY)
                || o + MIN_ENTRY > self.buf.len()
            {
                return Err(Error::Corrupt("index offsets"));
            }
            prev = o;
        }
        Ok(())
    }

    /// Entries in the partition.
    pub fn len(&self) -> usize {
        self.n
    }

    /// True when the partition has no entry.
    pub fn is_empty(&self) -> bool {
        self.n == 0
    }

    fn offset(&self, i: usize) -> usize {
        let b = &self.offsets[i * 4..i * 4 + 4];
        u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize
    }

    fn cursor(&self, i: usize) -> Result<Cursor<'a>> {
        let o = self.offset(i);
        if o < self.head || o + MIN_ENTRY > self.buf.len() {
            return Err(Error::Corrupt("index offsets"));
        }
        Ok(Cursor::new(&self.buf[o..]))
    }

    /// Entry `i`'s fence, `(last_key, last_ts)`.
    pub fn fence(&self, i: usize) -> Result<(&'a [u8], u64)> {
        let mut c = self.cursor(i)?;
        let k = c.bytes(MAX_KEY)?;
        Ok((k, c.u64()?))
    }

    /// Entry `i`'s block handle, checked to lie in `[lo, hi)`.
    pub fn handle(&self, i: usize, lo: u64, hi: u64) -> Result<Handle> {
        let mut c = self.cursor(i)?;
        c.bytes(MAX_KEY)?;
        c.u64()?;
        Handle::decode(&mut c)?.within(lo, hi)
    }

    /// Entry `i`, decoded whole, its handle checked to lie in `[lo, hi)`.
    pub fn meta(&self, i: usize, lo: u64, hi: u64) -> Result<BlockMeta> {
        let mut c = self.cursor(i)?;
        let m = BlockMeta::decode(&mut c)?;
        m.handle.within(lo, hi)?;
        Ok(m)
    }

    /// The first entry whose fence is at or after `(key, ts)`.
    pub fn find(&self, key: &[u8], ts: u64) -> Result<Option<usize>> {
        let (mut lo, mut hi) = (0, self.n);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let (k, t) = self.fence(mid)?;
            if cmp_entry(k, t, key, ts) == Ordering::Less {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        Ok((lo < self.n).then_some(lo))
    }
}

/// Decodes a whole partition, checking that fences ascend and that every block handle lies in
/// `[lo, hi)`.
pub fn decode_partition(buf: &[u8], lo: u64, hi: u64) -> Result<Vec<BlockMeta>> {
    let view = PartitionView::parse(buf)?;
    let mut out: Vec<BlockMeta> = Vec::with_capacity(view.len());
    for i in 0..view.len() {
        let b = view.meta(i, lo, hi)?;
        if let Some(p) = out.last()
            && cmp_entry(&p.last_key, p.last_ts, &b.last_key, b.last_ts) != Ordering::Less
        {
            return Err(Error::Corrupt("index fences out of order"));
        }
        out.push(b);
    }
    Ok(out)
}

/// The first item whose fence `(last_key, last_ts)` is at or after `(key, ts)`: the one that
/// holds the first entry at or after the target.
pub fn find_fence<T>(
    items: &[T],
    key: &[u8],
    ts: u64,
    fence: impl Fn(&T) -> (&[u8], u64),
) -> Option<usize> {
    let i = items.partition_point(|it| {
        let (k, t) = fence(it);
        cmp_entry(k, t, key, ts) == Ordering::Less
    });
    (i < items.len()).then_some(i)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(k: &str, ts: u64) -> BlockMeta {
        let mut z = Zone::new(1);
        z.observe(Some(b"v"));
        BlockMeta {
            last_key: k.as_bytes().to_vec(),
            last_ts: ts,
            handle: Handle {
                offset: 16,
                len: 100,
            },
            size: 200,
            entries: 3,
            min_ts: 1,
            max_ts: ts,
            flags: FLAG_CONTINUES,
            zones: vec![z],
        }
    }

    #[test]
    fn partitions_round_trip_and_find_fences() {
        let blocks = vec![meta("b", 5), meta("b", 2), meta("d", 9)];
        let mut out = Vec::new();
        encode_partition(&blocks, &mut out);
        let back = decode_partition(&out, 16, 116).unwrap();
        assert_eq!(back, blocks);
        assert!(back[0].continues());
        let view = PartitionView::parse(&out).unwrap();
        assert_eq!((view.len(), view.is_empty()), (3, false));
        assert_eq!(view.find(b"a", 1).unwrap(), Some(0));
        assert_eq!(view.find(b"b", 9).unwrap(), Some(0));
        assert_eq!(
            view.find(b"b", 4).unwrap(),
            Some(1),
            "a version straddling the edge"
        );
        assert_eq!(view.find(b"b", 1).unwrap(), Some(2));
        assert_eq!(view.find(b"e", 1).unwrap(), None);
        assert_eq!(
            view.handle(2, 16, 116).unwrap(),
            Handle {
                offset: 16,
                len: 100
            }
        );
        fn f(b: &BlockMeta) -> (&[u8], u64) {
            (b.last_key.as_slice(), b.last_ts)
        }
        assert_eq!(find_fence(&back, b"b", 4, f), Some(1));
        assert_eq!(find_fence(&back, b"e", 1, f), None);
        assert_eq!(Handle { offset: 4, len: 6 }.end(), 10);
        let mut empty = Vec::new();
        encode_partition(&[], &mut empty);
        assert!(PartitionView::parse(&empty).unwrap().is_empty());
    }

    #[test]
    fn bad_partitions_and_handles_are_refused() {
        let mut out = Vec::new();
        encode_partition(&[meta("d", 1), meta("b", 1)], &mut out);
        assert!(decode_partition(&out, 0, u64::MAX).is_err());
        let mut out = Vec::new();
        encode_partition(&[meta("b", 1)], &mut out);
        assert!(
            decode_partition(&out, 17, u64::MAX).is_err(),
            "a block before the data"
        );
        assert!(
            decode_partition(&out, 0, 115).is_err(),
            "a block past the data"
        );
        out.push(0);
        assert!(PartitionView::parse(&out).is_err());
        let mut m = meta("b", 1);
        m.flags = 4;
        let mut out = Vec::new();
        encode_partition(&[m], &mut out);
        assert!(decode_partition(&out, 0, u64::MAX).is_err());
        let mut m = meta("b", 1);
        m.size = MAX_BLOCK as u32 + 1;
        let mut out = Vec::new();
        encode_partition(&[m], &mut out);
        assert!(decode_partition(&out, 0, u64::MAX).is_err());
        // A lookup checks the offsets it follows: one into the count, one past the entries.
        for bad in [0u32, 1 << 20] {
            let mut out = Vec::new();
            encode_partition(&[meta("b", 1)], &mut out);
            let at = out.len() - 4;
            out[at..].copy_from_slice(&bad.to_le_bytes());
            let view = PartitionView::open(&out).unwrap();
            assert!(view.fence(0).is_err());
            assert!(view.handle(0, 0, u64::MAX).is_err());
            assert!(view.meta(0, 0, u64::MAX).is_err());
        }
        // A huge count in a small buffer is refused before anything is reserved.
        let mut huge = Vec::new();
        put_varint(&mut huge, 1 << 40);
        huge.extend_from_slice(&[0; 64]);
        assert!(PartitionView::parse(&huge).is_err());
        let wrap = Handle {
            offset: u64::MAX - 5,
            len: 100,
        };
        assert!(wrap.within(0, u64::MAX).is_err());
        assert_eq!(wrap.end(), u64::MAX);
        assert!(Handle { offset: 20, len: 0 }.within(0, 100).is_err());
    }
    /// The smallest entry there is, whose length every bound on offsets counts with.
    fn smallest() -> BlockMeta {
        BlockMeta {
            zones: Vec::new(),
            ..meta("", 5)
        }
    }

    #[test]
    fn an_offset_moved_by_one_byte_is_refused() {
        let mut good = Vec::new();
        encode_partition(&[smallest(), smallest(), smallest()], &mut good);
        assert_eq!(good.len(), 1 + 3 * (MIN_ENTRY + 4));
        let view = PartitionView::parse(&good).unwrap();
        assert!((0..3).all(|i| view.fence(i).unwrap() == (&b""[..], 5)));
        for (i, by) in [(0, 1), (1, -1), (2, -1), (2, 1)] {
            let mut bad = good.clone();
            let at = good.len() - 4 * (3 - i);
            let o = u32::from_le_bytes(bad[at..at + 4].try_into().unwrap());
            bad[at..at + 4].copy_from_slice(&o.checked_add_signed(by).unwrap().to_le_bytes());
            assert!(PartitionView::parse(&bad).is_err(), "offset {i} by {by}");
        }
        // The first entry may begin nowhere but behind the count, the last must fit.
        let mut one = Vec::new();
        encode_partition(&[smallest()], &mut one);
        for (o, whole) in [(0u32, false), (1, true), (2, false)] {
            let at = one.len() - 4;
            one[at..].copy_from_slice(&o.to_le_bytes());
            assert_eq!(PartitionView::parse(&one).is_ok(), whole);
            assert_eq!(PartitionView::open(&one).unwrap().fence(0).is_ok(), whole);
        }
    }

    #[test]
    fn an_entry_at_its_bounds_is_read_and_one_past_them_refused() {
        let zones = |n| (0..n).map(|_| Zone::new(1)).collect();
        let largest = |zones, size| BlockMeta {
            zones,
            size,
            ..meta("b", 1)
        };
        const SIZE: u32 = MAX_BLOCK as u32;
        for (m, fits) in [
            (largest(zones(MAX_ZONE_COLUMNS), SIZE), true),
            (largest(zones(MAX_ZONE_COLUMNS + 1), SIZE), false),
            (largest(zones(0), SIZE + 1), false),
        ] {
            let mut out = Vec::new();
            encode_partition(std::slice::from_ref(&m), &mut out);
            assert_eq!(
                decode_partition(&out, 0, u64::MAX).ok(),
                fits.then(|| vec![m])
            );
        }
    }
}
