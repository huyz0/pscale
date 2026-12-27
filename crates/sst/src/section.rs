//! A database section as a decoded page: the section's plaintext followed by a table of where
//! each index partition, filter partition and tombstone entry starts, so a point read finds its
//! partitions by binary search without decoding the section or allocating
//! ([SST format](../../../docs/design/sst-format.md) §7). This layout exists only in memory: the
//! decode hook builds it once per miss, and a cache keeps it as the section's page.
//!
//! ```text
//! plaintext  (pos: u32) × (index + filters + tombstones)
//! entries: u64  plain_len: u32  index: u32  filters: u32  tombstones: u32
//! ```

pub(crate) mod filters;

use crate::codec::{Cursor, put_bytes, put_varint};
use crate::entry::{KeyRange, MAX_KEY, RangeTombstone, cmp_entry, cmp_key};
use crate::error::{Error, Result};
use crate::index::Handle;
use crate::meta::MAX_TOMBSTONES;
use crate::sum::Sum;
use std::cmp::Ordering;
use xxhash_rust::xxh3::xxh3_64;

const TRAILER: usize = 8 + 4 * 4;

/// One index partition, as a database section names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexPart {
    /// The partition's last block's last user key.
    pub last_key: Vec<u8>,
    /// That block's last timestamp.
    pub last_ts: u64,
    /// Where the partition is.
    pub handle: Handle,
}

/// One filter partition, as a database section names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilterPart {
    /// The first user key the filter covers.
    pub first_key: Vec<u8>,
    /// The last user key the filter covers.
    pub last_key: Vec<u8>,
    /// Where the partition is.
    pub handle: Handle,
}

/// A database's section, opened: its key range, partitions and range tombstones.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DbSection {
    /// Entries of this database in the SST.
    pub entries: u64,
    /// The sum of those entries (OQ-121).
    pub sum: Sum,
    /// Its smallest user key; empty with no entries.
    pub min_key: Vec<u8>,
    /// Its largest user key; empty with no entries.
    pub max_key: Vec<u8>,
    /// Index partitions in key order.
    pub index: Vec<IndexPart>,
    /// Filter partitions in key order.
    pub filters: Vec<FilterPart>,
    /// Range tombstones, sorted by start.
    pub tombstones: Vec<RangeTombstone>,
}

impl DbSection {
    /// The section payload, with a hash of the rest of it at its end.
    pub fn encode(&self, out: &mut Vec<u8>) {
        let from = out.len();
        put_varint(out, self.entries);
        out.extend_from_slice(&self.sum.to_u64().to_le_bytes());
        put_bytes(out, &self.min_key);
        put_bytes(out, &self.max_key);
        put_varint(out, self.index.len() as u64);
        for p in &self.index {
            put_bytes(out, &p.last_key);
            out.extend_from_slice(&p.last_ts.to_le_bytes());
            p.handle.encode(out);
        }
        put_varint(out, self.filters.len() as u64);
        for p in &self.filters {
            put_bytes(out, &p.first_key);
            put_bytes(out, &p.last_key);
            p.handle.encode(out);
        }
        put_varint(out, self.tombstones.len() as u64);
        for t in &self.tombstones {
            put_bytes(out, &t.start);
            put_bytes(out, &t.end);
            out.extend_from_slice(&t.ts.to_le_bytes());
        }
        let hash = xxh3_64(&out[from..]);
        out.extend_from_slice(&hash.to_le_bytes());
    }

    /// Decodes a section payload; every partition handle must lie in `[lo, hi)` (the
    /// database's region before its section).
    pub fn decode(buf: &[u8], lo: u64, hi: u64) -> Result<Self> {
        let mut c = Cursor::new(buf);
        let entries = c.varint()?;
        let sum = Sum::from_u64(c.u64()?);
        let min_key = c.bytes(MAX_KEY)?.to_vec();
        let max_key = c.bytes(MAX_KEY)?.to_vec();
        let n = c.len(buf.len() / 21)?;
        let mut index = Vec::with_capacity(n);
        for _ in 0..n {
            let last_key = c.bytes(MAX_KEY)?.to_vec();
            index.push(IndexPart {
                last_key,
                last_ts: c.u64()?,
                handle: Handle::decode(&mut c)?.within(lo, hi)?,
            });
        }
        let n = c.len(buf.len() / 14)?;
        let mut filters = Vec::with_capacity(n);
        for _ in 0..n {
            let first_key = c.bytes(MAX_KEY)?.to_vec();
            let last_key = c.bytes(MAX_KEY)?.to_vec();
            filters.push(FilterPart {
                first_key,
                last_key,
                handle: Handle::decode(&mut c)?.within(lo, hi)?,
            });
        }
        let n = c.len(MAX_TOMBSTONES)?;
        let mut tombstones = Vec::with_capacity(n);
        for _ in 0..n {
            let start = c.bytes(MAX_KEY)?.to_vec();
            let end = c.bytes(MAX_KEY)?.to_vec();
            tombstones.push(RangeTombstone {
                start,
                end,
                ts: c.u64()?,
            });
        }
        if c.u64()? != hash_of(buf) {
            return Err(Error::Corrupt("the hash of a database section"));
        }
        if !c.is_empty() {
            return Err(Error::Corrupt("database section length"));
        }
        Ok(DbSection {
            entries,
            sum,
            min_key,
            max_key,
            index,
            filters,
            tombstones,
        })
    }

    /// True when the section has point entries.
    pub fn has_entries(&self) -> bool {
        self.entries > 0
    }
}

/// The hash of the section `plain` as [`DbSection::encode`] has it: of all before its last eight bytes.
fn hash_of(plain: &[u8]) -> u64 {
    xxh3_64(&plain[..plain.len().saturating_sub(8)])
}

mod table;
pub use table::{page, partitions, table_len, write_table};

/// A section page, borrowed.
#[derive(Clone, Copy, Debug)]
pub struct SectionView<'a> {
    plain: &'a [u8],
    table: &'a [u8],
    entries: u64,
    nidx: usize,
    nfil: usize,
    ntomb: usize,
}

fn u32_at(b: &[u8], at: usize) -> usize {
    u32::from_le_bytes(b[at..at + 4].try_into().expect("4 bytes")) as usize
}

impl<'a> SectionView<'a> {
    /// Reads the trailer and checks the table's bounds.
    pub fn parse(buf: &'a [u8]) -> Result<Self> {
        let Some(t) = buf.len().checked_sub(TRAILER) else {
            return Err(Error::Corrupt("section page"));
        };
        let tr = &buf[t..];
        let entries = u64::from_le_bytes(tr[..8].try_into().expect("8 bytes"));
        let (plain_len, nidx, nfil, ntomb) = (
            u32_at(tr, 8),
            u32_at(tr, 12),
            u32_at(tr, 16),
            u32_at(tr, 20),
        );
        let rows = nidx + nfil + ntomb;
        if plain_len.checked_add(rows * 4) != Some(t) {
            return Err(Error::Corrupt("section page"));
        }
        Ok(SectionView {
            plain: &buf[..plain_len],
            table: &buf[plain_len..t],
            entries,
            nidx,
            nfil,
            ntomb,
        })
    }

    fn at(&self, row: usize) -> Result<Cursor<'a>> {
        let p = u32_at(self.table, row * 4);
        match self.plain.get(p..) {
            Some(rest) => Ok(Cursor::new(rest)),
            None => Err(Error::Corrupt("section page position")),
        }
    }

    /// Point entries of the database in this SST.
    pub fn entries(&self) -> u64 {
        self.entries
    }

    /// The sum of the point entries.
    pub fn sum(&self) -> Result<Sum> {
        let mut c = Cursor::new(self.plain);
        c.varint()?;
        c.u64().map(Sum::from_u64)
    }

    /// Fails if the section is not as it was written, though it opened. Reads don't ask: a merge does, before
    /// it lets the file go.
    pub fn check(&self) -> Result<()> {
        let stored = self.plain.last_chunk().map(|h| u64::from_le_bytes(*h));
        if stored == Some(hash_of(self.plain)) {
            Ok(())
        } else {
            Err(Error::Unsound("a database section read"))
        }
    }

    /// The smallest and largest user keys; empty with no entries.
    pub fn key_range(&self) -> Result<(&'a [u8], &'a [u8])> {
        let mut c = Cursor::new(self.plain);
        c.varint()?;
        c.u64()?;
        Ok((c.bytes(MAX_KEY)?, c.bytes(MAX_KEY)?))
    }

    /// Index partitions.
    pub fn index_len(&self) -> usize {
        self.nidx
    }

    /// Index partition `i`: its last key, last timestamp and handle.
    pub fn index(&self, i: usize) -> Result<(&'a [u8], u64, Handle)> {
        debug_assert!(i < self.nidx);
        let mut c = self.at(i)?;
        Ok((c.bytes(MAX_KEY)?, c.u64()?, Handle::decode(&mut c)?))
    }

    /// Filter partitions.
    pub fn filter_len(&self) -> usize {
        self.nfil
    }

    /// Filter partition `i`: its first and last keys and handle.
    pub fn filter(&self, i: usize) -> Result<(&'a [u8], &'a [u8], Handle)> {
        debug_assert!(i < self.nfil);
        let mut c = self.at(self.nidx + i)?;
        Ok((
            c.bytes(MAX_KEY)?,
            c.bytes(MAX_KEY)?,
            Handle::decode(&mut c)?,
        ))
    }

    /// Range tombstone `i`: start, end, timestamp.
    pub fn tombstone(&self, i: usize) -> Result<(&'a [u8], &'a [u8], u64)> {
        debug_assert!(i < self.ntomb);
        let mut c = self.at(self.nidx + self.nfil + i)?;
        Ok((c.bytes(MAX_KEY)?, c.bytes(MAX_KEY)?, c.u64()?))
    }

    /// The first index partition whose fence is at or after `(key, ts)`.
    pub fn find_index(&self, key: &[u8], ts: u64) -> Result<Option<usize>> {
        let (mut lo, mut hi) = (0, self.nidx);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let mut c = self.at(mid)?;
            let k = c.bytes(MAX_KEY)?;
            if cmp_entry(k, c.u64()?, key, ts) == Ordering::Less {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        Ok((lo < self.nidx).then_some(lo))
    }

    /// The filter partition whose key range holds `key`; none, too, if no entry's does.
    pub fn find_filter(&self, key: &[u8]) -> Result<Option<Handle>> {
        let (mut lo, mut hi) = (0, self.nfil);
        // The partition at `hi`: its first key, and what of its row is still to be read.
        let mut at = None;
        while lo < hi {
            let mid = (lo + hi) / 2;
            let mut c = self.at(self.nidx + mid)?;
            let first = c.bytes(MAX_KEY)?;
            if cmp_key(c.bytes(MAX_KEY)?, key) == Ordering::Less {
                lo = mid + 1;
            } else {
                (hi, at) = (mid, Some((first, c)));
            }
        }
        match at {
            Some((first, mut c)) if cmp_key(first, key) != Ordering::Greater => {
                Handle::decode(&mut c).map(Some)
            }
            _ => Ok(None),
        }
    }

    /// The timestamp of the newest range tombstone covering `key` at or below `ts`.
    pub fn newest_tombstone(&self, key: &[u8], ts: u64) -> Result<Option<u64>> {
        let mut best = None;
        for i in 0..self.ntomb {
            let (s, e, t) = self.tombstone(i)?;
            if s > key {
                break;
            }
            if t <= ts && key < e && best.is_none_or(|b| t > b) {
                best = Some(t);
            }
        }
        Ok(best)
    }

    /// Range tombstones meeting `range`, owned.
    pub fn tombstones_meeting(&self, range: &KeyRange) -> Result<Vec<RangeTombstone>> {
        let mut out = Vec::new();
        for i in 0..self.ntomb {
            let (s, e, ts) = self.tombstone(i)?;
            if range.meets(&KeyRange::new(s, e)) {
                out.push(RangeTombstone {
                    start: s.to_vec(),
                    end: e.to_vec(),
                    ts,
                });
            }
        }
        Ok(out)
    }

    /// The section, owned; handles were checked when the page was built.
    pub fn to_section(&self) -> Result<DbSection> {
        DbSection::decode(self.plain, 0, u64::MAX)
    }
}

#[cfg(test)]
mod tests;
