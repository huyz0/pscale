//! Index partitions: one entry per data block, with its fence, handle, timestamp range and zone
//! maps ([SST format](../../../docs/design/sst-format.md) §4).

use crate::codec::{Cursor, put_bytes, put_varint};
use crate::entry::{MAX_KEY, cmp_entry, cmp_key};
use crate::error::{Error, Result};
use crate::heads::{Heads, MAX_PREFIX, common_prefix, head};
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
    /// The length of the block's page, once decompressed and with its heads: a scan sizes its rounds by it.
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
        let b = BlockRef::decode(c)?;
        Ok(BlockMeta {
            last_key: b.last_key.to_vec(),
            last_ts: b.last_ts,
            handle: b.handle,
            size: b.size,
            entries: b.entries,
            min_ts: b.min_ts,
            max_ts: b.max_ts,
            flags: b.flags,
            zones: zones_of(c, b.zones.0)?,
        })
    }
}

fn zones_of(c: &mut Cursor<'_>, n: usize) -> Result<Vec<Zone>> {
    (0..n).map(|_| Zone::decode(c)).collect()
}

/// A [`BlockMeta`] read in place: what a scan asks of each block in its range allocates nothing.
#[derive(Clone, Copy, Debug)]
pub struct BlockRef<'a> {
    /// [`BlockMeta::last_key`].
    pub last_key: &'a [u8],
    /// [`BlockMeta::last_ts`].
    pub last_ts: u64,
    /// [`BlockMeta::handle`].
    pub handle: Handle,
    /// [`BlockMeta::size`].
    pub size: u32,
    /// [`BlockMeta::entries`].
    pub entries: u32,
    /// [`BlockMeta::min_ts`].
    pub min_ts: u64,
    /// [`BlockMeta::max_ts`].
    pub max_ts: u64,
    flags: u8,
    /// How many zones there are, and where they lie.
    zones: (usize, Cursor<'a>),
}

impl<'a> BlockRef<'a> {
    /// Reads an entry up to its zones.
    fn decode(c: &mut Cursor<'a>) -> Result<Self> {
        let last_key = c.bytes(MAX_KEY)?;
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
        Ok(BlockRef {
            last_key,
            last_ts,
            handle,
            size,
            entries,
            min_ts,
            max_ts,
            flags,
            zones: (nz, *c),
        })
    }

    /// [`BlockMeta::continues`].
    pub fn continues(&self) -> bool {
        self.flags & FLAG_CONTINUES != 0
    }

    /// [`BlockMeta::zones`].
    pub fn zones(&self) -> Result<Vec<Zone>> {
        let (n, mut c) = self.zones;
        zones_of(&mut c, n)
    }
}

/// The smallest encoded `BlockMeta`: a one-byte key length and the fixed fields.
const MIN_ENTRY: usize = 1 + 8 + 12 + 4 + 4 + 8 + 8 + 1 + 1;
/// Bytes of a fence's head.
const HEAD: usize = 8;
/// What a partition says once its heads are made; 0 before.
const MADE: u8 = 1;

/// Encodes a partition: `count ‖ prefix ‖ made: 0 ‖ entries ‖ offsets`. `offsets` is one u32 per
/// entry, its position from the start of the payload, so that a lookup reads entries in place.
/// Its page has one thing more, made by [`fill`]: the eight bytes of every fence behind the
/// `prefix` all of them begin with, so that a lookup searches those and not the entries.
pub fn encode_partition(blocks: &[BlockMeta], out: &mut Vec<u8>) {
    let (mut entries, mut starts) = (Vec::new(), Vec::with_capacity(blocks.len()));
    for b in blocks {
        starts.push(entries.len() as u32);
        b.encode(&mut entries);
    }
    assemble(&entries, &starts, out);
}

/// [`encode_partition`] of `entries`, encoded one after another, which begin at `starts`.
pub(crate) fn assemble(entries: &[u8], starts: &[u32], out: &mut Vec<u8>) {
    let key = |at: &u32| {
        let mut c = Cursor::new(&entries[*at as usize..]);
        c.bytes(MAX_KEY).expect("a fence encoded here")
    };
    let prefix = match (starts.first(), starts.last()) {
        (Some(first), Some(last)) => {
            let n = common_prefix(key(first), key(last)).min(MAX_PREFIX);
            &key(first)[..n]
        }
        _ => &[],
    };
    let from = out.len();
    out.reserve(entries.len() + starts.len() * 4 + prefix.len() + 12);
    put_varint(out, starts.len() as u64);
    put_bytes(out, prefix);
    out.push(0);
    let head = (out.len() - from) as u32;
    out.extend_from_slice(entries);
    for at in starts {
        out.extend_from_slice(&(head + at).to_le_bytes());
    }
}

/// How many bytes longer than `stored`, a partition as [`encode_partition`] left it, its page is.
pub fn room(stored: &[u8]) -> usize {
    PartitionView::open(stored).map_or(0, |v| v.n * HEAD)
}

/// Writes the heads of the partition in the first `stored` bytes of its page, in the [`room`]
/// behind them: a decode hook's last step.
pub fn fill(page: &mut [u8], stored: usize) -> Result<()> {
    let Some((partition, heads)) = page.split_at_mut_checked(stored) else {
        return Err(Error::Corrupt("index heads"));
    };
    let view = PartitionView::open(partition)?;
    if view.heads.is_some() || heads.len() != view.n * HEAD {
        return Err(Error::Corrupt("index heads"));
    }
    for (i, to) in heads.as_chunks_mut().0.iter_mut().enumerate() {
        *to = head(view.fence(i)?.0, view.prefix.len(), HEAD).to_le_bytes();
    }
    let made = view.head - 1;
    partition[made] = MADE;
    Ok(())
}

/// Where the last search in a partition ended: so many fences have heads below that one.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Near {
    head: u64,
    at: usize,
}

/// A partition, borrowed: fences and handles are read in place.
#[derive(Clone, Copy, Debug)]
pub struct PartitionView<'a> {
    buf: &'a [u8],
    /// Where the first entry starts.
    head: usize,
    n: usize,
    offsets: &'a [u8],
    prefix: &'a [u8],
    /// None while there is only room for them.
    heads: Option<Heads<'a>>,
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
        let prefix = c.bytes(MAX_PREFIX)?;
        let (buf, heads) = match c.u8()? {
            0 => (buf, None),
            // They fit: `n` was bounded by more bytes an entry than a head has.
            MADE => {
                let (buf, heads) = buf.split_at(buf.len() - n * HEAD);
                (buf, Heads::new(heads, HEAD))
            }
            _ => return Err(Error::Corrupt("index heads")),
        };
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
            prefix,
            heads,
        })
    }

    /// Whether every fence begins with what the partition says they all do, if they are in order: a lookup
    /// that finds a key before or after that looks at none of them.
    pub(crate) fn has_its_prefix(&self) -> Result<bool> {
        let ends = [0, self.n.saturating_sub(1)];
        let ends = ends.into_iter().filter(|&i| i < self.n);
        let mut fences = ends.map(|i| Ok(self.fence(i)?.0.starts_with(self.prefix)));
        fences.try_fold(true, |all, it| it.map(|it| all && it))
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

    /// Entry `i`'s handle and [`BlockMeta::size`].
    pub fn place(&self, i: usize, lo: u64, hi: u64) -> Result<(Handle, u32)> {
        let mut c = self.cursor(i)?;
        c.bytes(MAX_KEY)?;
        c.u64()?;
        Ok((Handle::decode(&mut c)?.within(lo, hi)?, c.u32()?))
    }

    /// Entry `i` read in place, its handle checked to lie in `[lo, hi)`.
    pub fn block(&self, i: usize, lo: u64, hi: u64) -> Result<BlockRef<'a>> {
        let b = BlockRef::decode(&mut self.cursor(i)?)?;
        b.handle.within(lo, hi)?;
        Ok(b)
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
        self.find_near(&mut Near::default(), key, ts)
    }

    /// The same for one of several keys, quicker if it lies soon after that of the last call with
    /// `near`, which is for this partition alone.
    pub(crate) fn find_near(&self, near: &mut Near, key: &[u8], ts: u64) -> Result<Option<usize>> {
        let p = self.prefix.len();
        match cmp_key(&key[..key.len().min(p)], self.prefix) {
            Ordering::Less => return Ok((self.n > 0).then_some(0)),
            Ordering::Greater => return Ok(None),
            Ordering::Equal => {}
        }
        let (mut lo, mut hi) = (0, self.n);
        if let Some(heads) = &self.heads {
            let want = head(key, p, HEAD);
            lo = heads.below_from(if near.head <= want { near.at } else { 0 }, want);
            (near.head, near.at) = (want, lo);
            // Fences with the key's head: versions of a key, or keys told apart further on.
            hi = match want.checked_add(1) {
                _ if heads.get(lo) != Some(want) => lo,
                Some(next) => heads.below(next),
                None => self.n,
            };
        }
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
mod tests;
