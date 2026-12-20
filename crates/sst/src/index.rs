//! Index partitions: one entry per data block, with its fence, handle, timestamp range and zone
//! maps ([SST format](../../../docs/design/sst-format.md) §4).

use crate::codec::{Cursor, put_bytes, put_varint};
use crate::entry::{MAX_KEY, cmp_entry};
use crate::error::{Error, Result};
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
        self.offset + u64::from(self.len)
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
        let entries = c.u32()?;
        let min_ts = c.u64()?;
        let max_ts = c.u64()?;
        let flags = c.u8()?;
        let nz = usize::from(c.u8()?);
        if nz > MAX_ZONE_COLUMNS || flags & !FLAG_CONTINUES != 0 || min_ts > max_ts {
            return Err(Error::Corrupt("index entry"));
        }
        let zones = (0..nz)
            .map(|_| Zone::decode(c))
            .collect::<Result<Vec<_>>>()?;
        Ok(BlockMeta {
            last_key,
            last_ts,
            handle,
            entries,
            min_ts,
            max_ts,
            flags,
            zones,
        })
    }
}

/// Encodes a partition: `count ‖ entries`.
pub fn encode_partition(blocks: &[BlockMeta], out: &mut Vec<u8>) {
    put_varint(out, blocks.len() as u64);
    for b in blocks {
        b.encode(out);
    }
}

/// Decodes a partition, checking that fences ascend.
pub fn decode_partition(buf: &[u8]) -> Result<Vec<BlockMeta>> {
    let mut c = Cursor::new(buf);
    let n = c.len(buf.len())?;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let b = BlockMeta::decode(&mut c)?;
        if let Some(p) = out.last() {
            let p: &BlockMeta = p;
            if cmp_entry(&p.last_key, p.last_ts, &b.last_key, b.last_ts) != Ordering::Less {
                return Err(Error::Corrupt("index fences out of order"));
            }
        }
        out.push(b);
    }
    if !c.is_empty() {
        return Err(Error::Corrupt("index partition length"));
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
        let back = decode_partition(&out).unwrap();
        assert_eq!(back, blocks);
        assert!(back[0].continues());
        fn f(b: &BlockMeta) -> (&[u8], u64) {
            (b.last_key.as_slice(), b.last_ts)
        }
        assert_eq!(find_fence(&back, b"a", 1, f), Some(0));
        assert_eq!(find_fence(&back, b"b", 9, f), Some(0));
        assert_eq!(
            find_fence(&back, b"b", 4, f),
            Some(1),
            "a version straddling the edge"
        );
        assert_eq!(find_fence(&back, b"b", 1, f), Some(2));
        assert_eq!(find_fence(&back, b"e", 1, f), None);
        assert_eq!(Handle { offset: 4, len: 6 }.end(), 10);
    }

    #[test]
    fn bad_partitions_are_refused() {
        let mut out = Vec::new();
        encode_partition(&[meta("d", 1), meta("b", 1)], &mut out);
        assert!(decode_partition(&out).is_err());
        let mut out = Vec::new();
        encode_partition(&[meta("b", 1)], &mut out);
        out.push(0);
        assert!(decode_partition(&out).is_err());
        let mut m = meta("b", 1);
        m.flags = 4;
        let mut out = Vec::new();
        encode_partition(&[m], &mut out);
        assert!(decode_partition(&out).is_err());
    }
}
