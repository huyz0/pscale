//! Every entry of a database's blocks, one block after the other, held against all that lookups and scans
//! take from a block without looking: the order of its entries and its restart points. Its head table is
//! made anew whenever it is decoded, which checks the rest.

use super::{Block, RESTART_INTERVAL};
use crate::codec::Cursor;
use crate::entry::{EntryRef, Kind, MAX_KEY, MAX_VALUE, cmp_key};
use crate::error::{Error, Result};
use std::cmp::Ordering;

/// A walk over blocks in the order of their keys. It keeps the last key, so nothing is allocated for an
/// entry.
#[derive(Debug, Default)]
pub(crate) struct Walk {
    key: Vec<u8>,
    ts: u64,
    any: bool,
}

/// What a walk found of one block.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Walked {
    /// Its entries.
    pub(crate) entries: usize,
    /// The timestamps they are between.
    pub(crate) min_ts: u64,
    pub(crate) max_ts: u64,
    /// Its first entry is of the last key of the block before.
    pub(crate) goes_on: bool,
}

impl Walk {
    /// The last entry's key and timestamp.
    pub(crate) fn last(&self) -> (&[u8], u64) {
        (&self.key, self.ts)
    }

    /// Walks the block in `page`. `on` is given each entry, and whether its key is
    /// another than the one before.
    pub(crate) fn block(
        &mut self,
        page: &[u8],
        mut on: impl FnMut(&EntryRef<'_>, bool) -> Result<()>,
    ) -> Result<Walked> {
        let block = Block::open(page)?;
        let mut c = Cursor::new(block.entries);
        let mut w = Walked {
            entries: 0,
            min_ts: u64::MAX,
            max_ts: 0,
            goes_on: false,
        };
        while !c.is_empty() {
            let at = c.pos();
            let (shared, unshared) = (c.len(MAX_KEY)?, c.len(MAX_KEY)?);
            let vlen = c.len(MAX_VALUE)?;
            let suffix = c.take(unshared)?;
            let ts = c.u64_be()?;
            let kind = Kind::from_byte(c.u8()?)?;
            let value = c.take(vlen)?;
            if w.entries.is_multiple_of(RESTART_INTERVAL) {
                let i = w.entries / RESTART_INTERVAL;
                if shared != 0 || i >= block.restarts() || block.restart(i) != at {
                    return Err(Error::Unsound("a restart point"));
                }
            }
            let Some(rest) = self.key.get(shared..) else {
                return Err(Error::Unsound("a shared key prefix"));
            };
            // What both share needs no look: where they part tells their order.
            let new_key = match cmp_key(rest, suffix) {
                Ordering::Less => true,
                _ if !self.any => true,
                Ordering::Equal if ts < self.ts => false,
                _ => return Err(Error::Unsound("the order of entries")),
            };
            self.key.truncate(shared);
            self.key.extend_from_slice(suffix);
            (self.ts, self.any) = (ts, true);
            w.goes_on |= w.entries == 0 && !new_key;
            w.entries += 1;
            (w.min_ts, w.max_ts) = (w.min_ts.min(ts), w.max_ts.max(ts));
            let e = EntryRef {
                key: &self.key,
                ts,
                kind,
                value,
            };
            on(&e, new_key)?;
        }
        if block.restarts() != w.entries.div_ceil(RESTART_INTERVAL) || w.entries == 0 {
            return Err(Error::Unsound("restart points"));
        }
        Ok(w)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::BlockBuilder;

    fn walk(walk: &mut Walk, entries: &[(&[u8], u64)]) -> Result<Walked> {
        let mut b = BlockBuilder::new();
        for &(key, ts) in entries {
            b.add(&EntryRef {
                key,
                ts,
                kind: Kind::Put,
                value: b"v",
            });
        }
        walk.block(b.finish(), |_, _| Ok(()))
    }

    /// By key, and the newest of a key first, within a block and from one to the next.
    #[test]
    fn entries_out_of_order_are_refused() {
        for (a, b, is) in [
            ((&b"a"[..], 5), (&b"b"[..], 5), true),
            ((b"a", 5), (b"a", 4), true),
            ((b"a", 5), (b"a", 5), false),
            ((b"a", 5), (b"a", 6), false),
            ((b"ab", 5), (b"a", 4), false),
            ((b"b", 5), (b"a", 4), false),
        ] {
            let one = walk(&mut Walk::default(), &[a, b]);
            assert_eq!(one.is_ok(), is, "{a:?} {b:?}");
            let mut w = Walk::default();
            walk(&mut w, &[a]).unwrap();
            let two = walk(&mut w, &[b]);
            assert_eq!(two.map(|w| w.goes_on).ok(), is.then_some(a.0 == b.0));
        }
    }

    #[test]
    fn a_block_without_entries_is_refused() {
        assert!(walk(&mut Walk::default(), &[]).is_err());
    }
}
