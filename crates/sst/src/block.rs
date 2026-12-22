//! Data blocks: prefix-compressed entries with a restart point every 16 entries
//! ([SST format](../../../docs/design/sst-format.md) §3).

use crate::codec::{Cursor, put_varint};
use crate::entry::{EntryRef, Kind, MAX_KEY, MAX_VALUE, cmp_entry};
use crate::error::{Error, Result};
use std::cmp::Ordering;

mod cursor;
mod find;
pub use cursor::BlockCursor;
pub use find::Point;

/// Entries between restart points.
pub const RESTART_INTERVAL: usize = 16;
/// The uncompressed size a block is cut at.
pub const TARGET_BLOCK: usize = 32 * 1024;

/// Builds one block in a buffer it keeps between blocks.
#[derive(Debug, Default)]
pub struct BlockBuilder {
    buf: Vec<u8>,
    restarts: Vec<u32>,
    count: usize,
    last_key: Vec<u8>,
}

impl BlockBuilder {
    /// An empty builder.
    pub fn new() -> Self {
        Self::default()
    }

    /// Entries added since the last reset.
    pub fn len(&self) -> usize {
        self.count
    }

    /// True when no entry has been added since the last reset.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// The block's size if finished now.
    pub fn size(&self) -> usize {
        self.buf.len() + 4 * self.restarts.len() + 4
    }

    /// The most the block grows by when `e` is added.
    pub fn growth(e: &EntryRef<'_>) -> usize {
        3 * 10 + e.key.len() + 9 + e.value.len() + 4
    }

    /// Appends `e`, which the caller has checked sorts after the previous entry.
    pub fn add(&mut self, e: &EntryRef<'_>) {
        let shared = if self.count.is_multiple_of(RESTART_INTERVAL) {
            self.restarts.push(self.buf.len() as u32);
            0
        } else {
            self.last_key
                .iter()
                .zip(e.key)
                .take_while(|(a, b)| a == b)
                .count()
        };
        put_varint(&mut self.buf, shared as u64);
        put_varint(&mut self.buf, (e.key.len() - shared) as u64);
        put_varint(&mut self.buf, e.value.len() as u64);
        self.buf.extend_from_slice(&e.key[shared..]);
        self.buf.extend_from_slice(&e.ts.to_be_bytes());
        self.buf.push(e.kind as u8);
        self.buf.extend_from_slice(e.value);
        self.last_key.clear();
        self.last_key.extend_from_slice(e.key);
        self.count += 1;
    }

    /// Appends the restart array and returns the finished block; `reset` before reuse.
    pub fn finish(&mut self) -> &[u8] {
        for r in &self.restarts {
            self.buf.extend_from_slice(&r.to_le_bytes());
        }
        self.buf
            .extend_from_slice(&(self.restarts.len() as u32).to_le_bytes());
        &self.buf
    }

    /// Empties the builder, keeping its buffers.
    pub fn reset(&mut self) {
        self.buf.clear();
        self.restarts.clear();
        self.last_key.clear();
        self.count = 0;
    }
}

/// Asks for the cache line `at` is on, if there is one.
#[inline]
#[allow(unsafe_code)]
fn prefetch(at: Option<&u8>) {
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

/// A decoded view of one block's bytes.
#[derive(Clone, Copy, Debug)]
pub struct Block<'a> {
    entries: &'a [u8],
    restarts: &'a [u8],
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
    pub(crate) fn open(payload: &'a [u8]) -> Result<Self> {
        if payload.len() < 4 {
            return Err(Error::Corrupt("block shorter than its restart count"));
        }
        let (rest, n) = payload.split_at(payload.len() - 4);
        let n = u32::from_le_bytes([n[0], n[1], n[2], n[3]]) as usize;
        let Some(len) = n.checked_mul(4).filter(|&l| l <= rest.len()) else {
            return Err(Error::Corrupt("restart count"));
        };
        let (entries, restarts) = rest.split_at(rest.len() - len);
        let block = Block { entries, restarts };
        if n == 0 && !entries.is_empty() {
            return Err(Error::Corrupt("entries without a restart point"));
        }
        Ok(block)
    }

    /// The entries, without the restart array: what a [`BlockCursor`] steps through.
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
        assert!(Block::parse(&[0, 0, 0, 0, 9, 0, 0, 0]).is_err());
        assert!(Block::parse(&[7, 1, 2, 0, 0, 0, 0]).is_err());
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
        let at = good.len() - 4 * (es.len().div_ceil(RESTART_INTERVAL) + 1);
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
        for r in bad[at..good.len() - 4].chunks_exact_mut(4) {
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
        assert!(BlockBuilder::growth(&e) >= 3 + 8 + 1 + 1 + 3);
        b.add(&e);
        assert_eq!(b.len(), 1);
        let size = b.size();
        assert_eq!(b.finish().len(), size);
        b.reset();
        assert!(b.is_empty());
        assert_eq!(b.size(), 4);
    }
}
