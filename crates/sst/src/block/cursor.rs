//! [`BlockCursor`]: a block position that borrows nothing.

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

    /// Moves to the next entry of `entries` (a block's [`Block::entries`](crate::block::Block::entries), the same every
    /// step since the last reset); false at its end.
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
    pub fn entry<'a>(&'a self, entries: &'a [u8]) -> Option<EntryRef<'a>> {
        Some(EntryRef {
            key: &self.key,
            ts: self.ts,
            kind: self.kind?,
            value: &entries[self.value.0..self.value.1],
        })
    }

    /// The current key; empty before the first step.
    pub fn key(&self) -> &[u8] {
        &self.key
    }

    /// The current timestamp.
    pub fn ts(&self) -> u64 {
        self.ts
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::{Block, BlockBuilder};

    #[test]
    fn a_cursor_walks_a_block_as_the_iterator_does() {
        let mut b = BlockBuilder::new();
        for i in 0..40u32 {
            let k = format!("key{:04}", i / 2);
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
        while it.advance().unwrap() {
            assert!(cur.advance(block.entries()).unwrap());
            assert_eq!(cur.entry(block.entries()).unwrap(), it.entry());
            assert_eq!((cur.key(), cur.ts()), (it.entry().key, it.entry().ts));
        }
        assert!(!cur.advance(block.entries()).unwrap());
        assert!(cur.entry(block.entries()).is_none());
        cur.reset();
        assert!(cur.advance(block.entries()).unwrap());
        assert_eq!(cur.key(), b"key0000");
        // A shared prefix with nothing before it is corrupt.
        let mut bad = BlockCursor::new();
        let mut c2 = BlockCursor::new();
        c2.advance(block.entries()).unwrap();
        c2.advance(block.entries()).unwrap();
        bad.next = c2.next;
        assert!(bad.advance(block.entries()).is_err());
    }
}
