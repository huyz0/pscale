//! Opening an SST and point reads: at most three sequential range reads (filter, index
//! partition, block) once the top index is in hand ([SST format](../../../docs/design/sst-format.md) §7).

use crate::block::Block;
use crate::codec::{self, Opened};
use crate::entry::{KeyRange, Kind, MAX_KEY, MAX_VALUE, RangeTombstone};
use crate::error::{Error, Result};
use crate::index::{self, BlockMeta, Handle};
use crate::meta::{self, FOOTER_LEN, MAX_TOP_INDEX, OPEN_SUFFIX, SstMeta};
use crate::read::RangeRead;
use crate::ribbon::{self, Filter};
use bytes::Bytes;

/// The largest data block payload a reader accepts: one maximal entry.
pub const MAX_BLOCK: usize = MAX_VALUE + MAX_KEY + 64 * 1024;
/// The largest index or filter partition a reader accepts.
pub const MAX_PARTITION: usize = 4 * 1024 * 1024;

/// What one SST says about a key at a read timestamp.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lookup {
    /// The newest version at or below the read timestamp is a row.
    Found {
        /// Its commit timestamp.
        ts: u64,
        /// The row bytes, sharing the block's buffer.
        value: Bytes,
    },
    /// The newest event at or below the read timestamp deletes the key.
    Deleted {
        /// The delete's timestamp.
        ts: u64,
        /// True for a range tombstone, which loses to a row at the same timestamp.
        range: bool,
    },
    /// Nothing in this SST at or below the read timestamp.
    Absent,
}

impl Lookup {
    /// The event's timestamp and a tie-breaker (a row beats a range tombstone at the same ts);
    /// `None` for `Absent`. Merging lookups across SSTs keeps the largest.
    pub fn rank(&self) -> Option<(u64, bool)> {
        match self {
            Lookup::Found { ts, .. } => Some((*ts, true)),
            Lookup::Deleted { ts, range } => Some((*ts, !range)),
            Lookup::Absent => None,
        }
    }
}

/// Opens an SST from the object alone: one suffix read, two if the top index is larger than
/// the suffix.
pub async fn open<R: RangeRead>(src: &R) -> Result<SstMeta> {
    let tail = src
        .read_suffix(OPEN_SUFFIX)
        .await
        .map_err(|e| Error::Read(Box::new(e)))?;
    if tail.len() < FOOTER_LEN {
        return Err(Error::Corrupt("object shorter than a footer"));
    }
    let (top, object_len) = meta::parse_footer(&tail[tail.len() - FOOTER_LEN..])?;
    if top.len as usize > MAX_TOP_INDEX {
        return Err(Error::TooLarge("top index"));
    }
    let tail_start = object_len.saturating_sub(tail.len() as u64);
    let m = if top.offset >= tail_start
        && tail.len() as u64 == object_len.min(u64::from(OPEN_SUFFIX))
    {
        let at = (top.offset - tail_start) as usize;
        SstMeta::open(&tail[at..at + top.len as usize])?
    } else {
        SstMeta::open(&read(src, top).await?)?
    };
    if m.object_len != object_len {
        return Err(Error::Corrupt(
            "top index and footer disagree on the length",
        ));
    }
    Ok(m)
}

/// Reads one section by its handle.
pub(crate) async fn read<R: RangeRead>(src: &R, h: Handle) -> Result<Bytes> {
    let b = src
        .read_range(h.offset, h.len)
        .await
        .map_err(|e| Error::Read(Box::new(e)))?;
    if b.len() != h.len as usize {
        return Err(Error::Corrupt("short range read"));
    }
    Ok(b)
}

/// Opens an envelope into `Bytes`, sharing the read buffer when stored raw.
pub(crate) fn open_bytes(env: &Bytes, max: usize) -> Result<Bytes> {
    Ok(match codec::open(env, max)? {
        Opened::Borrowed(p) => env.slice_ref(p),
        Opened::Owned(v) => Bytes::from(v),
    })
}

/// An SST as a bucket sees it: its top index and the clip its manifest entry gives it.
#[derive(Clone, Debug)]
pub struct Sst<'m> {
    /// The top index.
    pub meta: &'m SstMeta,
    /// Keys outside the clip are not this SST's (after a split).
    pub clip: KeyRange,
}

impl<'m> Sst<'m> {
    /// An unclipped SST.
    pub fn new(meta: &'m SstMeta) -> Self {
        Sst {
            meta,
            clip: KeyRange::all(),
        }
    }

    /// The newest range tombstone covering `key` at or below `ts`.
    pub fn tombstone(&self, key: &[u8], ts: u64) -> Option<&'m RangeTombstone> {
        let meta: &'m SstMeta = self.meta;
        meta.tombstones
            .iter()
            .filter(|t| t.ts <= ts && t.covers(key))
            .max_by_key(|t| t.ts)
    }

    /// The newest event for `key` at or below `ts`.
    pub async fn get<R: RangeRead>(&self, src: &R, key: &[u8], ts: u64) -> Result<Lookup> {
        if !self.clip.contains(key) {
            return Ok(Lookup::Absent);
        }
        let tomb = self.tombstone(key, ts).map(|t| t.ts);
        let point = self.point(src, key, ts).await?;
        Ok(match (point, tomb) {
            (Some((pts, _)), Some(t)) if pts < t => Lookup::Deleted { ts: t, range: true },
            (Some((pts, Some(value))), _) => Lookup::Found { ts: pts, value },
            (Some((pts, None)), _) => Lookup::Deleted {
                ts: pts,
                range: false,
            },
            (None, Some(t)) => Lookup::Deleted { ts: t, range: true },
            (None, None) => Lookup::Absent,
        })
    }

    /// The newest point entry for `key` at or below `ts`: its timestamp and value (`None` for a
    /// Delete).
    async fn point<R: RangeRead>(
        &self,
        src: &R,
        key: &[u8],
        ts: u64,
    ) -> Result<Option<(u64, Option<Bytes>)>> {
        let m = self.meta;
        if !m.has_entries() || key < m.min_key.as_slice() || key > m.max_key.as_slice() {
            return Ok(None);
        }
        let fi = m.filters.partition_point(|f| f.last_key.as_slice() < key);
        let Some(f) = m.filters.get(fi).filter(|f| f.first_key.as_slice() <= key) else {
            return Ok(None);
        };
        let fbytes = open_bytes(&read(src, f.handle).await?, MAX_PARTITION)?;
        if !Filter::parse(&fbytes)?.may_contain(ribbon::key_hash(key)) {
            return Ok(None);
        }
        let Some(pi) = index::find_fence(&m.index, key, ts, |p| (p.last_key.as_slice(), p.last_ts))
        else {
            return Ok(None);
        };
        let blocks = index::decode_partition(&open_bytes(
            &read(src, m.index[pi].handle).await?,
            MAX_PARTITION,
        )?)?;
        let Some(bi) = index::find_fence(&blocks, key, ts, |b: &BlockMeta| {
            (b.last_key.as_slice(), b.last_ts)
        }) else {
            return Err(Error::Corrupt("index partition and top index disagree"));
        };
        let data = open_bytes(&read(src, blocks[bi].handle).await?, MAX_BLOCK)?;
        let mut it = Block::parse(&data)?.iter();
        if !it.seek(key, ts)? {
            return Err(Error::Corrupt("block and fence disagree"));
        }
        let e = it.entry();
        if e.key != key {
            return Ok(None);
        }
        let value = (e.kind == Kind::Put).then(|| data.slice_ref(e.value));
        Ok(Some((e.ts, value)))
    }

    /// False only when no key with `prefix` is in the SST, by its prefix filters. `prefix` must
    /// be one of the SST's prefix lengths; for any other length the answer is true.
    pub async fn may_contain_prefix<R: RangeRead>(&self, src: &R, prefix: &[u8]) -> Result<bool> {
        let m = self.meta;
        if !m
            .prefix_lens
            .iter()
            .any(|&l| usize::from(l) == prefix.len())
        {
            return Ok(true);
        }
        let range = KeyRange {
            start: prefix.to_vec(),
            end: successor(prefix),
        };
        for f in m
            .filters
            .iter()
            .filter(|f| range.meets_closed(&f.first_key, &f.last_key))
        {
            let fbytes = open_bytes(&read(src, f.handle).await?, MAX_PARTITION)?;
            if Filter::parse(&fbytes)?.may_contain(ribbon::prefix_hash(prefix)) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// The first key after every key that starts with `prefix`; none if there is no such key.
pub fn successor(prefix: &[u8]) -> Option<Vec<u8>> {
    let mut s = prefix.to_vec();
    while let Some(last) = s.pop() {
        if last < 0xFF {
            s.push(last + 1);
            return Some(s);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn successors_bound_prefixes() {
        assert_eq!(successor(b"ab"), Some(b"ac".to_vec()));
        assert_eq!(successor(&[1, 0xFF]), Some(vec![2]));
        assert_eq!(successor(&[0xFF, 0xFF]), None);
        assert_eq!(successor(b""), None);
    }

    #[test]
    fn lookups_rank_rows_over_range_tombstones_at_one_ts() {
        let row = Lookup::Found {
            ts: 5,
            value: Bytes::new(),
        };
        let range = Lookup::Deleted { ts: 5, range: true };
        let point = Lookup::Deleted {
            ts: 5,
            range: false,
        };
        assert!(row.rank() > range.rank());
        assert_eq!(row.rank(), point.rank());
        assert!(Lookup::Absent.rank() < range.rank());
    }
}
