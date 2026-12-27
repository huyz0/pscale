//! Data blocks: prefix-compressed entries with a restart point every 16 entries
//! ([SST format](../../../docs/design/sst-format.md) §3).

use crate::codec::Cursor;
use crate::entry::{EntryRef, Kind, MAX_KEY, MAX_VALUE, cmp_entry};
use crate::error::{Error, Result};
use std::cmp::Ordering;

mod build;
mod cursor;
mod find;
mod table;
mod walk;
pub use build::BlockBuilder;
pub use cursor::{BlockCursor, Key, Settled, Slack, prefetch_block};
pub use find::Point;
pub(crate) use find::{Hint, Search};
use table::Table;
pub use table::{fill, room};
pub(crate) use walk::Walk;

/// Entries between restart points.
pub const RESTART_INTERVAL: usize = 16;
/// The uncompressed size a block is cut at.
pub const TARGET_BLOCK: usize = 32 * 1024;
/// The trailer: how many restarts, then the head table's entries, width and prefix length.
const TRAILER: usize = 4 + 2 + 1 + 1;

/// Cache lines of a page's end that hold the heads of a few hundred short ones.
const TABLE_LINES: usize = 8;

/// Asks for the cache line `at` begins on, if there is one.
#[inline]
#[allow(unsafe_code)]
pub fn prefetch<T>(at: Option<&T>) {
    #[cfg(target_arch = "x86_64")]
    if let Some(b) = at {
        use std::arch::x86_64::{_MM_HINT_T0, _mm_prefetch};
        // SAFETY: SSE is part of x86-64; a prefetch has no effect but on the caches, and the
        // address is a live reference's.
        unsafe { _mm_prefetch::<_MM_HINT_T0>(std::ptr::from_ref(b).cast()) };
    }
    #[cfg(not(target_arch = "x86_64"))]
    let _ = at;
}

/// Asks for the end of a page a point read is about to open: a head table's prefix and heads lie
/// there, and only the trailer behind them says where.
#[inline]
pub(crate) fn prefetch_table(page: &[u8]) {
    for line in 0..TABLE_LINES {
        prefetch(
            page.len()
                .checked_sub(line * 64 + 1)
                .and_then(|at| page.get(at)),
        );
    }
}

/// Bytes of an entry, on average, from which on a scan asks for all of a block's at once.
const LONG: usize = 200;

/// A decoded view of one block's bytes.
#[derive(Clone, Copy, Debug)]
pub struct Block<'a> {
    entries: &'a [u8],
    restarts: &'a [u8],
    table: Option<Table<'a>>,
}

impl<'a> Block<'a> {
    /// Checks the restart array and returns a view of `payload`.
    pub fn parse(payload: &'a [u8]) -> Result<Self> {
        let block = Self::open(payload)?;
        let mut prev = 0usize;
        for i in 0..block.restarts() {
            let r = block.restart(i);
            if (i == 0 && r != 0) || (i > 0 && r <= prev) || r >= block.entries.len() {
                return Err(Error::Corrupt("restart offsets"));
            }
            prev = r;
        }
        Ok(block)
    }

    /// Checks the restart count only, for a lookup: it follows few offsets, each checked as it is
    /// read, and the page's seal vouches for the rest.
    #[inline]
    pub(crate) fn open(payload: &'a [u8]) -> Result<Self> {
        let Some((rest, t)) = payload.split_last_chunk::<TRAILER>() else {
            return Err(Error::Corrupt("block shorter than its trailer"));
        };
        let n = u32::from_le_bytes([t[0], t[1], t[2], t[3]]) as usize;
        let (rest, table) = Table::split(rest, u16::from_le_bytes([t[4], t[5]]), t[6], t[7])?;
        let Some(len) = n.checked_mul(4).filter(|&l| l <= rest.len()) else {
            return Err(Error::Corrupt("restart count"));
        };
        let (entries, restarts) = rest.split_at(rest.len() - len);
        let block = Block {
            entries,
            restarts,
            table,
        };
        if n == 0 && !entries.is_empty() {
            return Err(Error::Corrupt("entries without a restart point"));
        }
        Ok(block)
    }

    /// Which entry a lookup of `key` begins with, if the block has a head table, and asks for the place
    /// where that says where it lies.
    #[inline]
    pub(crate) fn first(&self, key: &[u8]) -> Option<u32> {
        let table = self.table.as_ref()?;
        let first = table.first(key);
        prefetch(table.positions().get(first).map(|p| &p[0]));
        Some(first as u32)
    }

    /// Asks for entry `i`, which [`Block::first`] told of.
    #[inline]
    pub(crate) fn prefetch_entry(&self, i: u32) {
        let at = self.table.as_ref();
        if let Some(at) = at.and_then(|t| t.positions().get(i as usize)) {
            let at = usize::from(u16::from_le_bytes(*at));
            // The value of a short row lies on the next line as a rule.
            prefetch(self.entries.get(at));
            prefetch(self.entries.get(at + 64));
        }
    }

    /// Asks for the start of every entry, for a scan about to visit them all. Where entries are
    /// long neither the processor's own prefetching nor a guess from the length of the last one
    /// finds the next; short ones are found by both, and asking costs more than it saves.
    #[inline]
    pub(crate) fn prefetch_all(&self) {
        let positions = self.table.as_ref().map_or(&[][..], Table::positions);
        if positions.len() * LONG > self.entries.len() {
            return;
        }
        for &at in positions {
            let at = usize::from(u16::from_le_bytes(at));
            prefetch(self.entries.get(at));
            prefetch(self.entries.get(at + 64));
        }
    }

    /// The entries, without what follows them: what a [`BlockCursor`] steps through.
    pub fn entries(&self) -> &'a [u8] {
        self.entries
    }

    fn restarts(&self) -> usize {
        self.restarts.len() / 4
    }

    fn restart(&self, i: usize) -> usize {
        let b = &self.restarts[i * 4..i * 4 + 4];
        u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize
    }

    /// The key and timestamp of restart point `i`, borrowed from the block (a restart entry
    /// shares no prefix, so its key is stored whole).
    fn restart_key(&self, i: usize) -> Result<(&'a [u8], u64)> {
        let Some(at) = self.entries.get(self.restart(i)..) else {
            return Err(Error::Corrupt("restart offsets"));
        };
        let mut c = Cursor::new(at);
        if c.len(MAX_KEY)? != 0 {
            return Err(Error::Corrupt("restart entry shares a prefix"));
        }
        let unshared = c.len(MAX_KEY)?;
        c.len(MAX_VALUE)?;
        let key = c.take(unshared)?;
        Ok((key, c.u64_be()?))
    }

    /// Asks for the first line of every restart entry at once: the search probes four or so of
    /// them, far apart, and each would wait for the one before. Not of very many, as entries of a
    /// few bytes have: most would be fetched for nothing.
    #[inline]
    fn prefetch_restarts(&self) {
        if self.restarts() > 32 {
            return;
        }
        for i in 0..self.restarts() {
            prefetch(self.entries.get(self.restart(i)));
        }
    }

    /// Where a search for `(key, ts)` starts: the last restart point whose entry is before it.
    fn start_for(&self, key: &[u8], ts: u64) -> Result<usize> {
        let (mut lo, mut hi) = (0usize, self.restarts());
        self.prefetch_restarts();
        while lo < hi {
            let mid = (lo + hi) / 2;
            let (k, t) = self.restart_key(mid)?;
            if cmp_entry(k, t, key, ts) == Ordering::Less {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        Ok(if lo == 0 { 0 } else { self.restart(lo - 1) })
    }

    /// An iterator positioned before the first entry, using `key` as its key buffer.
    pub fn iter_with(self, key: Vec<u8>) -> BlockIter<'a> {
        BlockIter {
            block: self,
            next: 0,
            key,
            ts: 0,
            kind: Kind::Put,
            value: &[],
            valid: false,
        }
    }

    /// An iterator positioned before the first entry.
    pub fn iter(self) -> BlockIter<'a> {
        self.iter_with(Vec::with_capacity(64))
    }
}

/// Walks one block's entries. Keys are rebuilt in a buffer the iterator owns, so a seek or a step
/// allocates nothing once the buffer has grown to the block's longest key.
#[derive(Debug)]
pub struct BlockIter<'a> {
    block: Block<'a>,
    next: usize,
    key: Vec<u8>,
    ts: u64,
    kind: Kind,
    value: &'a [u8],
    valid: bool,
}

impl<'a> BlockIter<'a> {
    /// The entry the iterator is on; only meaningful while `valid`.
    pub fn entry(&self) -> EntryRef<'_> {
        EntryRef {
            key: &self.key,
            ts: self.ts,
            kind: self.kind,
            value: self.value,
        }
    }

    /// True while the iterator is on an entry.
    pub fn valid(&self) -> bool {
        self.valid
    }

    /// Hands back the key buffer, for reuse by the next iterator.
    pub fn into_key_buffer(self) -> Vec<u8> {
        self.key
    }

    /// Moves to the next entry; false at the end of the block.
    pub fn advance(&mut self) -> Result<bool> {
        if self.next >= self.block.entries.len() {
            self.valid = false;
            return Ok(false);
        }
        self.decode_at(self.next)?;
        Ok(true)
    }

    fn decode_at(&mut self, pos: usize) -> Result<()> {
        let entries = self.block.entries;
        let mut c = Cursor::new(&entries[pos..]);
        let shared = c.len(MAX_KEY)?;
        let unshared = c.len(MAX_KEY)?;
        let vlen = c.len(MAX_VALUE)?;
        if shared > self.key.len() || shared + unshared > MAX_KEY || (shared > 0 && !self.valid) {
            return Err(Error::Corrupt("shared key prefix"));
        }
        let suffix = c.take(unshared)?;
        self.key.truncate(shared);
        self.key.extend_from_slice(suffix);
        self.ts = c.u64_be()?;
        self.kind = Kind::from_byte(c.u8()?)?;
        self.value = c.take(vlen)?;
        self.next = pos + c.pos();
        self.valid = true;
        Ok(())
    }

    /// Positions the iterator on the first entry at or after `(key, ts)` in entry order; false
    /// when every entry is before it.
    pub fn seek(&mut self, key: &[u8], ts: u64) -> Result<bool> {
        self.valid = false;
        self.next = self.block.start_for(key, ts)?;
        while self.advance()? {
            if cmp_entry(&self.key, self.ts, key, ts) != Ordering::Less {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(entries: &[(Vec<u8>, u64, Kind, Vec<u8>)]) -> Vec<u8> {
        let mut b = BlockBuilder::new();
        for (k, ts, kind, v) in entries {
            b.add(&EntryRef {
                key: k,
                ts: *ts,
                kind: *kind,
                value: v,
            });
        }
        b.finish().to_vec()
    }

    fn sample(n: usize) -> Vec<(Vec<u8>, u64, Kind, Vec<u8>)> {
        (0..n)
            .map(|i| {
                let kind = if i % 5 == 4 { Kind::Delete } else { Kind::Put };
                let v = if kind == Kind::Put {
                    vec![i as u8; i % 9]
                } else {
                    vec![]
                };
                (
                    format!("key{:05}", i / 2).into_bytes(),
                    100 - (i % 2) as u64,
                    kind,
                    v,
                )
            })
            .collect()
    }

    #[test]
    fn iterates_every_entry_back_in_order() {
        let es = sample(100);
        let bytes = build(&es);
        let mut it = Block::parse(&bytes).unwrap().iter();
        for (k, ts, kind, v) in &es {
            assert!(it.advance().unwrap());
            let e = it.entry();
            assert_eq!((e.key, e.ts, e.kind, e.value), (&k[..], *ts, *kind, &v[..]));
        }
        assert!(!it.advance().unwrap());
        assert!(!it.valid());
    }

    #[test]
    fn seek_finds_the_first_entry_at_or_after_the_target() {
        let es = sample(100);
        let bytes = build(&es);
        let block = Block::parse(&bytes).unwrap();
        let mut it = block.iter();
        for (k, ts, _, _) in &es {
            assert!(it.seek(k, *ts).unwrap());
            assert_eq!((it.entry().key, it.entry().ts), (&k[..], *ts));
            // A read at a newer timestamp lands on the newest version.
            assert!(it.seek(k, u64::MAX).unwrap());
            assert_eq!(it.entry().key, &k[..]);
            assert_eq!(it.entry().ts, 100);
        }
        assert!(it.seek(b"a", 0).unwrap());
        assert_eq!(it.entry().key, b"key00000");
        assert!(!it.seek(b"zzz", 0).unwrap());
        // Between versions: ts 99.5 does not exist, so the next older one is found.
        assert!(it.seek(b"key00003", 99).unwrap());
        assert_eq!((it.entry().key, it.entry().ts), (&b"key00003"[..], 99));
        assert!(it.seek(b"key00003", 98).unwrap());
        assert_eq!(it.entry().key, b"key00004");
        let buf = it.into_key_buffer();
        assert!(buf.capacity() >= 8);
    }

    #[test]
    fn an_empty_block_has_no_entries() {
        let bytes = build(&[]);
        let found = Block::parse(&bytes).unwrap().find(b"a", 1).unwrap();
        assert_eq!(found, Point::PastEnd);
        let mut it = Block::parse(&bytes).unwrap().iter();
        assert!(!it.advance().unwrap());
        assert!(!it.seek(b"a", 1).unwrap());
    }

    #[test]
    fn corrupt_blocks_are_refused_not_misread() {
        assert!(Block::parse(&[1, 0]).is_err());
        assert!(Block::parse(&[0, 0, 0, 0, 9, 0, 0, 0, 0, 0, 0, 0]).is_err());
        assert!(Block::parse(&[7, 1, 2, 0, 0, 0, 0, 0, 0, 0, 0]).is_err());
        let es = sample(40);
        let good = build(&es);
        // Every single-byte change either fails to decode or decodes to something; it never panics.
        for i in 0..good.len() {
            let mut bad = good.clone();
            bad[i] ^= 0xA5;
            if let Ok(b) = Block::parse(&bad) {
                let mut it = b.iter();
                while let Ok(true) = it.advance() {}
                let _ = it.seek(b"key00007", 5);
            }
            if let Ok(b) = Block::open(&bad) {
                let _ = b.find(b"key00007", 5);
            }
        }
        // Restart offsets that do not ascend from 0, or lie outside.
        let end = good.len() - TRAILER;
        let at = end - 4 * es.len().div_ceil(RESTART_INTERVAL);
        let (first, next) = (at..at + 4, at + 4..at + 8);
        let second = good[next.clone()].to_vec();
        for (r, offset) in [
            (first.clone(), second),
            (next.clone(), vec![0; 4]),
            (next, (at as u32).to_le_bytes().to_vec()),
        ] {
            let mut bad = good.clone();
            bad[r].copy_from_slice(&offset);
            assert!(Block::parse(&bad).is_err(), "{offset:?}");
        }
        let mut bad = good.clone();
        for r in bad[at..end].chunks_exact_mut(4) {
            r.copy_from_slice(&u32::MAX.to_le_bytes());
        }
        assert!(Block::open(&bad).unwrap().find(b"key00007", 5).is_err());
    }

    #[test]
    fn builder_reports_size_and_resets() {
        let mut b = BlockBuilder::new();
        assert!(b.is_empty());
        let e = EntryRef {
            key: b"abc",
            ts: 1,
            kind: Kind::Put,
            value: b"v",
        };
        b.add(&e);
        assert_eq!(b.len(), 1);
        let size = b.size();
        assert_eq!(b.finish().len(), size);
        b.reset();
        assert!(b.is_empty());
        assert_eq!(b.size(), TRAILER);
    }
}
