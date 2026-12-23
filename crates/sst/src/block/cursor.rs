//! [`BlockCursor`]: a block position that borrows nothing.

use crate::block::{Block, prefetch};
use crate::codec::Cursor;
use crate::entry::{EntryRef, Kind, MAX_KEY, MAX_VALUE, cmp_key};
use crate::error::{Error, Result};
use crate::heads::common_prefix;
use std::ops::Range;

/// A position in a block that borrows nothing: the caller passes the block to each step. A
/// merge keeps one per input beside the pages it reads, which a [`BlockIter`](super::BlockIter) cannot do
/// without borrowing its own owner. Steps allocate nothing once the key buffer has grown.
#[derive(Debug, Default)]
pub struct BlockCursor {
    next: usize,
    /// The key, of `len` bytes, and at least [`SLACK`] more once it has held one.
    key: Vec<u8>,
    len: usize,
    ts: u64,
    kind: Option<Kind>,
    value: (usize, usize),
    repeats: Option<bool>,
}

/// Bytes with others behind them that may be read as well, so that a few are copied as one or two
/// whole registers rather than by a call.
#[derive(Clone, Copy, Debug)]
pub struct Slack<'a> {
    /// The bytes and what lies behind them.
    bytes: &'a [u8],
    len: usize,
}

impl<'a> Slack<'a> {
    /// The first `len` of `bytes`.
    ///
    /// # Panics
    ///
    /// If there are not as many.
    #[inline]
    pub fn new(bytes: &'a [u8], len: usize) -> Self {
        assert!(len <= bytes.len());
        Slack { bytes, len }
    }

    /// Appends them to `out`.
    #[inline]
    pub fn append_to(self, out: &mut Vec<u8>) {
        let end = out.len() + self.len;
        match self.bytes.first_chunk::<SLACK>() {
            Some(whole) if self.len <= SLACK => {
                out.extend_from_slice(whole);
                out.truncate(end);
            }
            _ => out.extend_from_slice(self.get()),
        }
    }

    /// The bytes themselves.
    #[inline]
    pub fn get(self) -> &'a [u8] {
        &self.bytes[..self.len]
    }
}

/// How many bytes [`Slack`] copies at once, and zeros behind a cursor's key.
const SLACK: usize = 32;

/// Bytes a scan asks for ahead of where it reads, at least. An entry is found from the one before
/// it, so without that the scan waits for the memory of each.
const AHEAD: usize = 768;

/// Asks for the lines of a block's page that a cursor entering it reads first.
#[inline]
pub fn prefetch_block(page: &[u8]) {
    prefetch(page.last());
    for line in 0..AHEAD / 64 {
        prefetch(page.get(line * 64));
    }
}

/// The key a scan settled last, live or not: its older versions are passed over.
#[derive(Debug, Default)]
pub struct Settled {
    /// The key, unless it is the one the cursor is on.
    pub key: Vec<u8>,
    /// It is the one the cursor is on.
    pub fresh: bool,
}

impl Settled {
    /// Makes `key` the one settled last.
    #[inline]
    pub fn keep(&mut self, key: &[u8]) {
        self.key.clear();
        self.key.extend_from_slice(key);
    }
}

impl BlockCursor {
    /// A cursor before the first entry of whatever block it is next given.
    pub fn new() -> Self {
        Self::default()
    }

    /// Moves back before the first entry, keeping the key buffer.
    pub fn reset(&mut self) {
        self.next = 0;
        self.len = 0;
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
        if shared > self.len || shared + unshared > MAX_KEY || (shared > 0 && self.kind.is_none()) {
            return Err(Error::Corrupt("shared key prefix"));
        }
        let suffix = c.take(unshared)?;
        self.repeats = (shared > 0).then_some(unshared == 0 && shared == self.len);
        self.go_on(shared, suffix, entries, self.next + c.pos() - unshared);
        self.ts = c.u64_be()?;
        self.kind = Some(Kind::from_byte(c.u8()?)?);
        let at = self.next + c.pos();
        c.take(vlen)?;
        self.value = (at, at + vlen);
        self.next += c.pos();
        Ok(true)
    }

    /// Steps through the entries of `entries` that follow the one it is on, as [`BlockCursor::advance`]
    /// would, and gives `row` the key of each row a snapshot at `at` sees and where in the block its
    /// value lies, until `row` says no more. It stops on the last entry it passed: before the first
    /// whose key is at or after `until`, or at the end of the block.
    ///
    /// One loop with nothing between it and the block but what tells a row from an old version: this
    /// is most of a scan.
    pub fn run(
        &mut self,
        entries: &[u8],
        at: u64,
        until: Option<&[u8]>,
        settled: &mut Settled,
        mut row: impl FnMut(Slack<'_>, Range<usize>) -> bool,
    ) -> Result<()> {
        if self.kind.is_none() {
            return Ok(());
        }
        // How much of `until` the last key begins with. Keys ascend: one that shares more than that
        // with the last is on the same side of `until`, and its own bytes are not looked at.
        let mut agree = until.map_or(0, |u| common_prefix(self.key(), u));
        while self.next < entries.len() {
            let mut c = Cursor::new(&entries[self.next..]);
            let shared = c.len(MAX_KEY)?;
            let unshared = c.len(MAX_KEY)?;
            let vlen = c.len(MAX_VALUE)?;
            if shared > self.len || shared + unshared > MAX_KEY {
                return Err(Error::Corrupt("shared key prefix"));
            }
            let suffix_at = self.next + c.pos();
            let suffix = c.take(unshared)?;
            let again = match shared {
                0 => suffix == self.key(),
                _ => unshared == 0 && shared == self.len,
            };
            // The entries further on are about as long as this one.
            let ahead = self.next + (4 * (unshared + vlen)).max(AHEAD);
            prefetch(entries.get(ahead));
            prefetch(entries.get(ahead + 64));
            if again && settled.fresh {
                c.take(8 + 1 + vlen)?;
                self.next += c.pos();
                continue;
            }
            if let Some(until) = until
                && shared <= agree
            {
                let rest = &until[shared..];
                let same = common_prefix(suffix, rest);
                if cmp_key(&suffix[same..], &rest[same..]).is_ge() {
                    return Ok(());
                }
                agree = shared + same;
            }
            let ts = c.u64_be()?;
            let kind = Kind::from_byte(c.u8()?)?;
            let from = self.next + c.pos();
            c.take(vlen)?;
            if settled.fresh && ts > at {
                settled.keep(self.key());
            }
            settled.fresh = ts <= at;
            self.go_on(shared, suffix, entries, suffix_at);
            (self.ts, self.kind) = (ts, Some(kind));
            self.value = (from, from + vlen);
            self.repeats = Some(again);
            self.next += c.pos();
            if settled.fresh
                && kind == Kind::Put
                && !row(Slack::new(&self.key, self.len), from..from + vlen)
            {
                return Ok(());
            }
        }
        Ok(())
    }

    /// The entry the cursor is on, its value borrowed from `entries`; none before the first
    /// step or after the last.
    #[inline]
    pub fn entry<'a>(&'a self, entries: &'a [u8]) -> Option<EntryRef<'a>> {
        Some(EntryRef {
            key: self.key(),
            ts: self.ts,
            kind: self.kind?,
            value: &entries[self.value.0..self.value.1],
        })
    }

    /// Where in the block the value of the entry it is on lies.
    #[inline]
    pub fn value(&self) -> Range<usize> {
        self.value.0..self.value.1
    }

    /// The current key; empty before the first step.
    #[inline]
    pub fn key(&self) -> &[u8] {
        &self.key[..self.len]
    }

    /// Makes the key the first `shared` bytes it has and `suffix`, which lies in `entries` at `at`.
    #[inline]
    fn go_on(&mut self, shared: usize, suffix: &[u8], entries: &[u8], at: usize) {
        self.len = shared + suffix.len();
        if self.key.len() < self.len + SLACK {
            self.key.resize(self.len + SLACK, 0);
        }
        let to = &mut self.key[shared..];
        match (
            to.first_chunk_mut::<SLACK>(),
            entries.get(at..).and_then(<[u8]>::first_chunk::<SLACK>),
        ) {
            (Some(to), Some(whole)) if suffix.len() <= SLACK => *to = *whole,
            _ => to[..suffix.len()].copy_from_slice(suffix),
        }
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
    use proptest::prelude::*;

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

    /// Keys that share all, some or nothing with the one before, shorter and longer than what is
    /// copied at once, each with some versions.
    fn block_of(rows: &[(usize, Vec<(bool, usize)>)]) -> Vec<u8> {
        let mut keys: Vec<Vec<u8>> = (0..rows.len())
            .map(|i| {
                let long = [0, 3, 31, 32, 33, 70][rows[i].0 % 6];
                let mut k = vec![b'a' + (i / 7) as u8, i as u8];
                k.resize(2 + long, b'k');
                k
            })
            .collect();
        keys.sort();
        let mut b = BlockBuilder::new();
        for (key, (_, versions)) in keys.iter().zip(rows) {
            for (v, &(put, len)) in versions.iter().enumerate() {
                b.add(&EntryRef {
                    key,
                    ts: 10 - v as u64,
                    kind: if put { Kind::Put } else { Kind::Delete },
                    value: &vec![v as u8; if put { len } else { 0 }],
                });
            }
        }
        b.finish().to_vec()
    }

    fn some_rows() -> impl Strategy<Value = Vec<(usize, Vec<(bool, usize)>)>> {
        let versions = prop::collection::vec((prop::bool::weighted(0.8), 0usize..90), 1..5);
        prop::collection::vec((0usize..6, versions), 1..60)
    }

    proptest! {
        /// A run equals steps that skip what a snapshot does not see, wherever it starts, stops
        /// and is cut off.
        #[test]
        fn a_run_gives_what_steps_would(
            rows in some_rows(), at in 5u64..12, first in 0usize..4, n in 1usize..9,
            until in prop::option::of((0usize..60, 0usize..3)),
        ) {
            let page = block_of(&rows);
            let block = Block::parse(&page).unwrap();
            let entries = block.entries();
            // Every entry, and those a snapshot sees: a key's first at or below it.
            let mut all = vec![];
            let mut c = BlockCursor::new();
            while c.advance(entries).unwrap() {
                let e = c.entry(entries).unwrap();
                all.push((e.key.to_vec(), e.ts, e.kind, e.value.to_vec()));
            }
            let until = until.map(|(i, cut)| {
                let mut k = all[i % all.len()].0.clone();
                match cut {
                    0 => k.truncate(1),
                    1 => k.push(0),
                    _ => {}
                }
                k
            });
            let first = first.min(all.len() - 1);
            let mut c = BlockCursor::new();
            (0..=first).for_each(|_| assert!(c.advance(entries).unwrap()));
            // The key it is on is settled if this version of it, or one before, is seen.
            let seen = |i: usize| all[i].1 <= at;
            let mut settled = Settled { key: vec![], fresh: seen(first) };
            let below = |k: &[u8]| until.as_ref().is_none_or(|u| k < &u[..]);
            // The cursor is on an entry below `until`, as its callers have it.
            prop_assume!(below(&all[first].0));
            let last = (0..all.len()).filter(|&i| below(&all[i].0)).max().unwrap();
            let want: Vec<_> = (first + 1..=last)
                .filter(|&i| seen(i) && all[i].2 == Kind::Put)
                .filter(|&i| !(0..i).any(|j| all[j].0 == all[i].0 && seen(j)))
                .map(|i| (all[i].0.clone(), all[i].3.clone()))
                .collect();
            let mut got = vec![];
            loop {
                let mut left = n;
                c.run(entries, at, until.as_deref(), &mut settled, |k, v| {
                    got.push((k.get().to_vec(), entries[v].to_vec()));
                    left -= 1;
                    left > 0
                }).unwrap();
                if left > 0 {
                    break;
                }
                let e = c.entry(entries).unwrap();
                prop_assert_eq!((e.key, e.value), (&got.last().unwrap().0[..], &got.last().unwrap().1[..]));
            }
            prop_assert_eq!(got, want);
            // It consumed nothing of the entry it stopped before.
            let next = c.advance(entries).unwrap().then(|| c.key().to_vec());
            prop_assert_eq!(next.as_ref(), all.get(last + 1).map(|e| &e.0));
        }

        /// Bytes no writer made are refused or misread, never read past.
        #[test]
        fn a_run_over_damaged_bytes_ends(rows in some_rows(), at in 0usize..4000, to: u8, cut in 0usize..4000) {
            let page = block_of(&rows);
            let len = Block::parse(&page).unwrap().entries().len();
            let mut entries = page[..len].to_vec();
            entries[at % len] = to;
            entries.truncate(len - cut % len);
            let mut c = BlockCursor::new();
            if c.advance(&entries).is_ok() {
                let mut settled = Settled::default();
                let _ = c.run(&entries, 9, None, &mut settled, |k, v| k.get().len() + v.len() < 1 << 20);
            }
        }
    }

    #[test]
    fn a_run_from_before_the_first_entry_does_nothing() {
        let page = block_of(&[(0, vec![(true, 1)])]);
        let entries = Block::parse(&page).unwrap().entries();
        let mut c = BlockCursor::new();
        let mut settled = Settled::default();
        c.run(entries, 99, None, &mut settled, |_, _| panic!("a row"))
            .unwrap();
        assert!(c.entry(entries).is_none() && !settled.fresh);
    }

    #[test]
    fn slack_appends_its_own_bytes_alone() {
        let bytes: Vec<u8> = (0..80).collect();
        for behind in [0, 1, 40] {
            for len in [0, 1, 31, 32, 33, 40] {
                let mut out = vec![9];
                let s = Slack::new(&bytes[..len + behind], len);
                s.append_to(&mut out);
                assert_eq!((&out[1..], s.get()), (&bytes[..len], &bytes[..len]));
            }
        }
    }
}
