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

use crate::codec::{Cursor, put_bytes, put_varint};
use crate::entry::{KeyRange, MAX_KEY, RangeTombstone, cmp_entry};
use crate::error::{Error, Result};
use crate::index::Handle;
use crate::meta::MAX_TOMBSTONES;
use std::cmp::Ordering;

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
    /// The section payload.
    pub fn encode(&self, out: &mut Vec<u8>) {
        put_varint(out, self.entries);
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
    }

    /// Decodes a section payload; every partition handle must lie in `[lo, hi)` (the
    /// database's region before its section).
    pub fn decode(buf: &[u8], lo: u64, hi: u64) -> Result<Self> {
        let mut c = Cursor::new(buf);
        let entries = c.varint()?;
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
        if !c.is_empty() {
            return Err(Error::Corrupt("database section length"));
        }
        Ok(DbSection {
            entries,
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

/// Validates a section's plaintext (every partition handle in `[lo, hi)`) and appends its
/// position table, in place.
pub fn page(mut plain: Vec<u8>, lo: u64, hi: u64) -> Result<Vec<u8>> {
    let len = plain.len();
    let len32 = u32::try_from(len).map_err(|_| Error::TooLarge("section"))?;
    let mut pos: Vec<u32> = Vec::new();
    let mut c = Cursor::new(&plain);
    let entries = c.varint()?;
    c.bytes(MAX_KEY)?;
    c.bytes(MAX_KEY)?;
    let nidx = c.len(len / 21)?;
    for _ in 0..nidx {
        pos.push(c.pos() as u32);
        c.bytes(MAX_KEY)?;
        c.u64()?;
        Handle::decode(&mut c)?.within(lo, hi)?;
    }
    let nfil = c.len(len / 14)?;
    for _ in 0..nfil {
        pos.push(c.pos() as u32);
        c.bytes(MAX_KEY)?;
        c.bytes(MAX_KEY)?;
        Handle::decode(&mut c)?.within(lo, hi)?;
    }
    let ntomb = c.len(MAX_TOMBSTONES)?;
    for _ in 0..ntomb {
        pos.push(c.pos() as u32);
        c.bytes(MAX_KEY)?;
        c.bytes(MAX_KEY)?;
        c.u64()?;
    }
    if !c.is_empty() {
        return Err(Error::Corrupt("database section length"));
    }
    plain.reserve_exact(pos.len() * 4 + TRAILER);
    for p in pos {
        plain.extend_from_slice(&p.to_le_bytes());
    }
    plain.extend_from_slice(&entries.to_le_bytes());
    for n in [len32, nidx as u32, nfil as u32, ntomb as u32] {
        plain.extend_from_slice(&n.to_le_bytes());
    }
    Ok(plain)
}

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
        let bad = Error::Corrupt("section page");
        let t = buf.len().checked_sub(TRAILER).ok_or(bad)?;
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
        let rest = self
            .plain
            .get(p..)
            .ok_or(Error::Corrupt("section page position"))?;
        Ok(Cursor::new(rest))
    }

    /// Point entries of the database in this SST.
    pub fn entries(&self) -> u64 {
        self.entries
    }

    /// The smallest and largest user keys; empty with no entries.
    pub fn key_range(&self) -> Result<(&'a [u8], &'a [u8])> {
        let mut c = Cursor::new(self.plain);
        c.varint()?;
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
            let (k, t, _) = self.index(mid)?;
            if cmp_entry(k, t, key, ts) == Ordering::Less {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        Ok((lo < self.nidx).then_some(lo))
    }

    /// The filter partition whose key range holds `key`.
    pub fn find_filter(&self, key: &[u8]) -> Result<Option<Handle>> {
        let (mut lo, mut hi) = (0, self.nfil);
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.filter(mid)?.1 < key {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo == self.nfil {
            return Ok(None);
        }
        let (first, _, h) = self.filter(lo)?;
        Ok((first <= key).then_some(h))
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
mod tests {
    use super::*;

    fn section() -> DbSection {
        let h = |o| Handle { offset: o, len: 10 };
        DbSection {
            entries: 7,
            min_key: b"a".to_vec(),
            max_key: b"z".to_vec(),
            index: vec![
                IndexPart {
                    last_key: b"f".to_vec(),
                    last_ts: 3,
                    handle: h(100),
                },
                IndexPart {
                    last_key: b"z".to_vec(),
                    last_ts: 1,
                    handle: h(110),
                },
            ],
            filters: vec![
                FilterPart {
                    first_key: b"a".to_vec(),
                    last_key: b"k".to_vec(),
                    handle: h(120),
                },
                FilterPart {
                    first_key: b"m".to_vec(),
                    last_key: b"z".to_vec(),
                    handle: h(130),
                },
            ],
            tombstones: vec![
                RangeTombstone {
                    start: b"b".to_vec(),
                    end: b"d".to_vec(),
                    ts: 4,
                },
                RangeTombstone {
                    start: b"c".to_vec(),
                    end: b"e".to_vec(),
                    ts: 6,
                },
            ],
        }
    }

    #[test]
    fn a_page_answers_as_its_section() {
        let s = section();
        let mut plain = Vec::new();
        s.encode(&mut plain);
        let page = page(plain, 100, 140).unwrap();
        let v = SectionView::parse(&page).unwrap();
        assert_eq!(v.to_section().unwrap(), s);
        assert_eq!(v.entries(), 7);
        assert_eq!(v.key_range().unwrap(), (&b"a"[..], &b"z"[..]));
        assert_eq!((v.index_len(), v.filter_len()), (2, 2));
        assert_eq!(v.find_index(b"a", 9).unwrap(), Some(0));
        assert_eq!(v.find_index(b"f", 2).unwrap(), Some(1));
        assert_eq!(v.find_index(b"zz", 9).unwrap(), None);
        assert_eq!(v.find_filter(b"c").unwrap().map(|h| h.offset), Some(120));
        assert_eq!(v.find_filter(b"l").unwrap(), None);
        assert_eq!(v.find_filter(b"q").unwrap().map(|h| h.offset), Some(130));
        assert_eq!(v.find_filter(b"zz").unwrap(), None);
        assert_eq!(v.newest_tombstone(b"c", 9).unwrap(), Some(6));
        assert_eq!(v.newest_tombstone(b"c", 5).unwrap(), Some(4));
        assert_eq!(v.newest_tombstone(b"d", 5).unwrap(), None);
        assert_eq!(v.newest_tombstone(b"a", 9).unwrap(), None);
        assert_eq!(
            v.tombstones_meeting(&KeyRange::new(b"d", b"q"))
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn damaged_pages_and_sections_are_refused() {
        let mut plain = Vec::new();
        section().encode(&mut plain);
        assert!(page(plain.clone(), 100, 125).is_err(), "a handle past hi");
        let mut long = plain.clone();
        long.push(0);
        assert!(page(long, 100, 140).is_err());
        let good = page(plain, 100, 140).unwrap();
        assert!(SectionView::parse(&good[..good.len() - 1]).is_err());
        assert!(SectionView::parse(&good[..3]).is_err());
        let mut lie = good.clone();
        let n = lie.len();
        lie[n - 4] = 200;
        assert!(SectionView::parse(&lie).is_err());
    }

    #[test]
    fn sections_round_trip_and_bound_their_handles() {
        let s = DbSection {
            entries: 3,
            min_key: b"a".to_vec(),
            max_key: b"z".to_vec(),
            index: vec![IndexPart {
                last_key: b"z".to_vec(),
                last_ts: 3,
                handle: Handle {
                    offset: 516,
                    len: 40,
                },
            }],
            filters: vec![FilterPart {
                first_key: b"a".to_vec(),
                last_key: b"z".to_vec(),
                handle: Handle {
                    offset: 556,
                    len: 80,
                },
            }],
            tombstones: vec![RangeTombstone {
                start: b"c".to_vec(),
                end: b"d".to_vec(),
                ts: 7,
            }],
        };
        let mut out = Vec::new();
        s.encode(&mut out);
        assert_eq!(DbSection::decode(&out, 516, 636).unwrap(), s);
        assert!(s.has_entries());
        assert!(DbSection::decode(&out, 520, 636).is_err());
        assert!(DbSection::decode(&out, 516, 600).is_err());
        for cut in 0..out.len() {
            assert!(
                DbSection::decode(&out[..cut], 516, 636).is_err(),
                "cut at {cut}"
            );
        }
        let mut long = out.clone();
        long.push(0);
        assert!(DbSection::decode(&long, 516, 636).is_err());
    }
}
