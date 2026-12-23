//! [`BlockCursor`]: a block position that borrows nothing.

use crate::block::Block;
use crate::codec::Cursor;
use crate::entry::{EntryRef, Kind, MAX_KEY, MAX_VALUE};
use crate::error::{Error, Result};

/// A position in a block that borrows nothing: the caller passes the block to each step. A
/// merge keeps one per input beside the pages it reads, which a [`BlockIter`](super::BlockIter) cannot do
/// without borrowing its own owner. Steps allocate nothing once the key buffer has grown.
#[derive(Debug, Default)]
pub struct BlockCursor {
    next: usize,
    key: Vec<u8>,
    ts: u64,
    kind: Option<Kind>,
    value: (usize, usize),
    repeats: Option<bool>,
}

impl BlockCursor {
    /// A cursor before the first entry of whatever block it is next given.
    pub fn new() -> Self {
        Self::default()
    }

    /// Moves back before the first entry, keeping the key buffer.
    pub fn reset(&mut self) {
        self.next = 0;
        self.key.clear();
        self.kind = None;
    }

    /// Moves to before the first entry of the block in `page`, or, given `from`, to before an entry
    /// that few entries lie between and the first at or after it: those before are passed over
    /// unread. Returns how long the block's [`entries`](crate::block::Block::entries) are, which
    /// are the start of the page.
    pub fn enter(&mut self, page: &[u8], from: Option<&[u8]>) -> Result<usize> {
        let block = Block::open(page)?;
        self.reset();
        if let Some(from) = from {
            self.next = block.start_for(from, u64::MAX)?;
        }
        Ok(block.entries().len())
    }

    /// Moves to the next entry of `entries` (a block's [`Block::entries`](crate::block::Block::entries), the same every
    /// step since the last reset); false at its end.
    #[inline]
    pub fn advance(&mut self, entries: &[u8]) -> Result<bool> {
        if self.next >= entries.len() {
            self.kind = None;
            return Ok(false);
        }
        let mut c = Cursor::new(&entries[self.next..]);
        let shared = c.len(MAX_KEY)?;
        let unshared = c.len(MAX_KEY)?;
        let vlen = c.len(MAX_VALUE)?;
        if shared > self.key.len()
            || shared + unshared > MAX_KEY
            || (shared > 0 && self.kind.is_none())
        {
            return Err(Error::Corrupt("shared key prefix"));
        }
        let suffix = c.take(unshared)?;
        self.repeats = (shared > 0).then_some(unshared == 0 && shared == self.key.len());
        self.key.truncate(shared);
        self.key.extend_from_slice(suffix);
        self.ts = c.u64_be()?;
        self.kind = Some(Kind::from_byte(c.u8()?)?);
        let at = self.next + c.pos();
        c.take(vlen)?;
        self.value = (at, at + vlen);
        self.next += c.pos();
        Ok(true)
    }

    /// The entry the cursor is on, its value borrowed from `entries`; none before the first
    /// step or after the last.
    #[inline]
    pub fn entry<'a>(&'a self, entries: &'a [u8]) -> Option<EntryRef<'a>> {
        Some(EntryRef {
            key: &self.key,
            ts: self.ts,
            kind: self.kind?,
            value: &entries[self.value.0..self.value.1],
        })
    }

    /// The current key; empty before the first step.
    #[inline]
    pub fn key(&self) -> &[u8] {
        &self.key
    }

    /// Whether the entry's key is that of the entry before it in the block: another version of
    /// one row. None where the entry stores its key whole, as a block's first entry does.
    #[inline]
    pub fn repeats(&self) -> Option<bool> {
        self.repeats
    }

    /// The current entry's kind; none when on no entry.
    #[inline]
    pub fn kind(&self) -> Option<Kind> {
        self.kind
    }

    /// The current timestamp.
    #[inline]
    pub fn ts(&self) -> u64 {
        self.ts
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::BlockBuilder;

    #[test]
    fn a_cursor_walks_a_block_as_the_iterator_does() {
        let mut b = BlockBuilder::new();
        for i in 0..40u32 {
            // Two versions of each key, and every other key goes on from the one before it.
            let k = format!("key{:04}{}", i / 4, &"x"[..(i / 2 % 2) as usize]);
            b.add(&EntryRef {
                key: k.as_bytes(),
                ts: 100 - u64::from(i % 2),
                kind: if i % 3 == 0 { Kind::Delete } else { Kind::Put },
                value: if i % 3 == 0 {
                    &[]
                } else {
                    &[7, 8, 9][..(i % 3) as usize]
                },
            });
        }
        let bytes = b.finish().to_vec();
        let block = Block::parse(&bytes).unwrap();
        let mut it = block.iter();
        let mut cur = BlockCursor::new();
        assert!(cur.entry(block.entries()).is_none());
        let (mut n, mut before) = (0usize, Vec::new());
        while it.advance().unwrap() {
            assert!(cur.advance(block.entries()).unwrap());
            assert_eq!(cur.entry(block.entries()).unwrap(), it.entry());
            assert_eq!((cur.key(), cur.ts()), (it.entry().key, it.entry().ts));
            assert!(cur.repeats().is_none_or(|r| r == (cur.key() == before)));
            assert_eq!(cur.repeats().is_none(), n.is_multiple_of(16));
            before = cur.key().to_vec();
            n += 1;
        }
        assert!(!cur.advance(block.entries()).unwrap());
        assert!(cur.entry(block.entries()).is_none());
        cur.reset();
        assert!(cur.advance(block.entries()).unwrap());
        assert_eq!(cur.key(), b"key0000");
        // Entered anywhere, it comes to the first entry of the key within a restart interval.
        for i in 0..10u32 {
            let key = format!("key{i:04}");
            let end = cur.enter(&bytes, Some(key.as_bytes())).unwrap();
            assert_eq!(end, block.entries().len());
            let mut steps = 0;
            while cur.key() < key.as_bytes() {
                assert!(cur.advance(&bytes[..end]).unwrap());
                steps += 1;
            }
            assert_eq!((cur.key(), cur.ts()), (key.as_bytes(), 100), "{key}");
            assert!(steps <= 17, "{steps} steps to {key}");
        }
        cur.enter(&bytes, Some(b"z")).unwrap();
        while cur.advance(block.entries()).unwrap() {}
        assert_eq!(cur.enter(&bytes, None).unwrap(), block.entries().len());
        assert!(cur.advance(block.entries()).unwrap());
        assert_eq!(cur.key(), b"key0000");
        assert!(cur.enter(&bytes[..3], None).is_err());
        // A shared prefix with nothing before it is corrupt.
        let mut bad = BlockCursor::new();
        let mut c2 = BlockCursor::new();
        c2.advance(block.entries()).unwrap();
        c2.advance(block.entries()).unwrap();
        bad.next = c2.next;
        assert!(bad.advance(block.entries()).is_err());
    }
}
