//! [`Block::find`]: the point read of a block.

use super::{Block, prefetch};
use crate::codec::Cursor;
use crate::entry::{Kind, MAX_KEY, MAX_VALUE, cmp_entry};
use crate::error::{Error, Result};
use crate::heads::common_prefix;
use std::cmp::Ordering;

/// Cache lines a search asks for ahead of where it reads: entries are often longer than one, and
/// the search touches only the head of each.
const AHEAD: usize = 8;

/// What [`Block::find`] found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Point<'a> {
    /// The key's newest entry at or below the timestamp asked for.
    At {
        /// Its commit timestamp.
        ts: u64,
        /// Its kind.
        kind: Kind,
        /// Its value, borrowed from the block.
        value: &'a [u8],
    },
    /// The entry the block holds in its place is another key's.
    Absent,
    /// Every entry sorts before the one asked for.
    PastEnd,
}

/// What is known of where a lookup's entry lies in its block.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Hint {
    /// Nothing.
    None,
    /// What [`Block::first`] said.
    First(u32),
    /// A finished search.
    Search(Search),
}

/// How far a search of a block's restart points has come: the first at or after the entry looked
/// for is one of `lo..=hi`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Search {
    lo: u32,
    hi: u32,
}

impl<'a> Block<'a> {
    /// The newest entry of `key` at or below `ts`, what a point read asks for, by the block's head
    /// table if it has one that tells. Allocates nothing.
    #[inline]
    pub fn find(&self, key: &[u8], ts: u64) -> Result<Point<'a>> {
        self.find_by(None, key, ts)
    }

    /// The same, given what [`Block::first`] said of the key.
    #[inline]
    fn find_by(&self, first: Option<u32>, key: &[u8], ts: u64) -> Result<Point<'a>> {
        if let Some(t) = &self.table
            && let Some(found) = t.find(self.entries, first.map(|i| i as usize), key, ts)?
        {
            return Ok(found);
        }
        self.walk(self.start_for(key, ts)?, key, ts)
    }

    /// The search for `(key, ts)` among the restart points, for a block without a table.
    #[inline]
    pub(crate) fn search(&self) -> Option<Search> {
        self.table.is_none().then(|| self.search_restarts())
    }

    /// The same for any block: where the entries of a range begin, which no table tells.
    #[inline]
    pub(crate) fn search_restarts(&self) -> Search {
        Search {
            lo: 0,
            hi: self.restarts() as u32,
        }
    }

    /// Where the walk of a finished search begins.
    #[inline]
    pub(super) fn start_of(&self, s: Search) -> usize {
        s.lo.checked_sub(1).map_or(0, |i| self.restart(i as usize))
    }

    /// Halves what `s` has left, and asks for the entry it looks at next, or for those to walk
    /// over in the end. Whether anything is left.
    #[inline]
    pub(crate) fn halve(&self, s: &mut Search, key: &[u8], ts: u64) -> Result<bool> {
        if s.lo < s.hi {
            let mid = (s.lo + s.hi) / 2;
            let (k, t) = self.restart_key(mid as usize)?;
            if cmp_entry(k, t, key, ts) == Ordering::Less {
                s.lo = mid + 1;
            } else {
                s.hi = mid;
            }
        }
        self.prefetch_search(s);
        Ok(s.lo < s.hi)
    }

    /// Asks for what [`Block::halve`] or [`Block::find_from`] reads next.
    #[inline]
    pub(crate) fn prefetch_search(&self, s: &Search) {
        if s.lo < s.hi {
            let mid = (s.lo + s.hi) / 2;
            prefetch(self.entries.get(self.restart(mid as usize)));
        } else if s.hi > 0 {
            let at = self.restart(s.lo as usize - 1);
            for line in 0..AHEAD {
                prefetch(self.entries.get(at + line * 64));
            }
        }
    }

    /// [`Block::find`] with what `hint` tells.
    #[inline]
    pub(crate) fn find_from(&self, hint: Hint, key: &[u8], ts: u64) -> Result<Point<'a>> {
        match hint {
            Hint::None => self.find(key, ts),
            Hint::First(i) => self.find_by(Some(i), key, ts),
            Hint::Search(s) => self.walk(self.start_of(s), key, ts),
        }
    }

    /// [`Block::find`] without the table, from the entry at `start`. Rebuilds no key: an entry that shares more bytes with the one before it than that one
    /// shares with `key` sorts on the same side of `key`, so its own bytes are not looked at.
    fn walk(&self, start: usize, key: &[u8], ts: u64) -> Result<Point<'a>> {
        let Some(from) = self.entries.get(start..) else {
            return Err(Error::Corrupt("restart offsets"));
        };
        for line in 1..AHEAD {
            prefetch(from.get(line * 64));
        }
        let mut c = Cursor::new(from);
        // The previous entry's key length, and how much of `key` it begins with.
        let (mut prev, mut agree) = (0usize, 0usize);
        while !c.is_empty() {
            prefetch(from.get(c.pos() + AHEAD * 64));
            prefetch(from.get(c.pos() + AHEAD * 64 + 64));
            let shared = c.len(MAX_KEY)?;
            let unshared = c.len(MAX_KEY)?;
            let vlen = c.len(MAX_VALUE)?;
            if shared > prev || shared + unshared > MAX_KEY {
                return Err(Error::Corrupt("shared key prefix"));
            }
            let suffix = c.take(unshared)?;
            prev = shared + unshared;
            let at = c.u64_be()?;
            let kind = Kind::from_byte(c.u8()?)?;
            let value = c.take(vlen)?;
            if shared > agree {
                continue;
            }
            let rest = &key[shared..];
            let same = common_prefix(suffix, rest);
            agree = shared + same;
            match (suffix.get(same), rest.get(same)) {
                (None, None) if at <= ts => {
                    return Ok(Point::At {
                        ts: at,
                        kind,
                        value,
                    });
                }
                (None, _) => {}
                (Some(a), Some(b)) if a < b => {}
                (Some(_), _) => return Ok(Point::Absent),
            }
        }
        Ok(Point::PastEnd)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::BlockBuilder;
    use crate::entry::EntryRef;

    /// Every key and timestamp near the block's, keys that are prefixes or extensions of one
    /// another among them, found by [`Block::find`] as by an iterator's seek.
    #[test]
    fn find_answers_as_a_seek_does() {
        let mut es = Vec::new();
        for i in 0..60u8 {
            let stem = [b'k', i / 12, i % 12];
            for tail in [&b""[..], b"\0", b"a", b"ab", b"b\xff"] {
                for ts in [9u64, 7, 4] {
                    if (usize::from(i) + tail.len() + ts as usize).is_multiple_of(3) {
                        let kind = if i % 7 == 0 { Kind::Delete } else { Kind::Put };
                        let v = if kind == Kind::Put {
                            vec![i; 3]
                        } else {
                            vec![]
                        };
                        es.push(([&stem[..], tail].concat(), ts, kind, v));
                    }
                }
            }
        }
        let mut b = BlockBuilder::new();
        for (key, ts, kind, value) in &es {
            let (ts, kind) = (*ts, *kind);
            b.add(&EntryRef {
                key,
                ts,
                kind,
                value,
            });
        }
        let bytes = b.finish().to_vec();
        let block = Block::parse(&bytes).unwrap();
        let mut it = block.iter();
        let (mut hits, mut asked) = (0, 0);
        for i in 0..64u8 {
            for tail in [
                &b""[..],
                b"\0",
                b"\0\0",
                b"a",
                b"aa",
                b"ab",
                b"b",
                b"b\xff",
                b"c",
            ] {
                let key = [&[b'k', i / 12, i % 12][..], tail].concat();
                for ts in 3..=10 {
                    let want = if !it.seek(&key, ts).unwrap() {
                        Point::PastEnd
                    } else if it.entry().key == key {
                        hits += 1;
                        let e = it.entry();
                        let i = es.iter().position(|x| x.0 == key && x.1 == e.ts).unwrap();
                        assert_eq!(e.value, &es[i].3[..]);
                        Point::At {
                            ts: es[i].1,
                            kind: es[i].2,
                            value: &es[i].3,
                        }
                    } else {
                        Point::Absent
                    };
                    assert_eq!(block.find(&key, ts).unwrap(), want, "{key:?} at {ts}");
                    let start = block.start_for(&key, ts).unwrap();
                    assert_eq!(block.walk(start, &key, ts).unwrap(), want);
                    let mut s = Search {
                        lo: 0,
                        hi: block.restarts() as u32,
                    };
                    while block.halve(&mut s, &key, ts).unwrap() {}
                    assert_eq!(block.find_from(Hint::Search(s), &key, ts).unwrap(), want);
                    let first = block.first(&key).map_or(Hint::None, Hint::First);
                    assert_eq!(block.find_from(first, &key, ts).unwrap(), want);
                    asked += 1;
                }
            }
        }
        assert!(hits > 500 && asked > 2 * hits, "{hits} of {asked}");
        assert_eq!(block.find(b"", 1).unwrap(), Point::Absent);
    }
    /// A key may be as long as a key can be, and a damaged entry may not make it longer.
    #[test]
    fn keys_end_at_their_longest() {
        let key = vec![b'k'; MAX_KEY];
        let mut b = BlockBuilder::new();
        for ts in [9, 4] {
            b.add(&EntryRef {
                key: &key,
                ts,
                kind: Kind::Put,
                value: b"v",
            });
        }
        let mut bytes = b.finish().to_vec();
        let found = Block::parse(&bytes).unwrap().find(&key, 4).unwrap();
        let (ts, kind, value) = (4, Kind::Put, &b"v"[..]);
        assert_eq!(found, Point::At { ts, kind, value });
        // The second entry: two bytes of what it shares, then one of what it does not, which was 0.
        let second = (1 + 2 + 1) + MAX_KEY + (8 + 1 + 1);
        assert_eq!(bytes[second + 2], 0);
        bytes[second + 2] = 1;
        let e = Block::parse(&bytes).unwrap().find(&key, 4).unwrap_err();
        assert!(matches!(e, Error::Corrupt("shared key prefix")), "{e:?}");
    }
}
