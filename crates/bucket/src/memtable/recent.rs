//! The last keys committed, so that a look for changes in a long range need not go through it.

use std::collections::VecDeque;
use std::mem::size_of;
use std::ops::{Bound, RangeBounds};

use pscale_clock::Timestamp;

/// Keys it holds at most.
const KEYS: usize = 4_096;
/// And their bytes.
const BYTES: usize = 256 << 10;

type Key = (Timestamp, Box<[u8]>);

/// The keys of all versions newer than `since`, and maybe of older ones. It stops once nobody asked for so many
/// writes that all noted since would be gone, so that who never asks pays for no more than that.
#[derive(Debug)]
pub(super) struct Recent {
    since: Timestamp,
    keys: VecDeque<Key>,
    bytes: usize,
    /// The most that it ever held, with places that are free.
    charged: usize,
    /// Keys added since someone asked for it; none if it has stopped.
    unasked: Option<usize>,
}

fn size(key: &[u8]) -> usize {
    size_of::<Key>() + key.len()
}

fn is_in(range: (Bound<&[u8]>, Bound<&[u8]>), key: &[u8]) -> bool {
    RangeBounds::<[u8]>::contains(&range, key)
}

impl Recent {
    /// None yet, where no version is newer than `since`.
    pub(super) fn new(since: Timestamp) -> Self {
        Self {
            since,
            keys: VecDeque::new(),
            bytes: 0,
            charged: 0,
            unasked: Some(0),
        }
    }

    /// Someone asks for it, where no version is newer than `newest`.
    pub(super) fn ask(&mut self, newest: Timestamp) {
        if self.unasked.replace(0).is_none() {
            self.since = newest;
        }
    }

    /// Whether keys are to be added.
    #[inline]
    pub(super) fn is_on(&self) -> bool {
        self.unasked.is_some()
    }

    /// Whether it has every key changed after `ts`.
    pub(super) fn reaches(&self, ts: Timestamp) -> bool {
        self.is_on() && self.since <= ts
    }

    pub(super) fn len(&self) -> usize {
        self.keys.len()
    }

    /// Adds a key committed at `ts`, in place of the first ones if they are too many. Returns the bytes
    /// that it holds more than it ever did.
    pub(super) fn add(&mut self, key: Box<[u8]>, ts: Timestamp) -> usize {
        self.unasked = self.unasked.map(|n| n + 1).filter(|n| *n <= KEYS);
        if !self.is_on() {
            (self.keys, self.bytes) = (VecDeque::new(), 0);
            return 0;
        }
        let size_of_it = size(&key);
        // Room first, so that its place does not grow past what is charged.
        while self.keys.len() >= KEYS || self.bytes + size_of_it > BYTES {
            let Some((ts, key)) = self.keys.pop_front() else {
                // Too long to be held at all.
                self.since = self.since.max(ts);
                return 0;
            };
            self.bytes -= size(&key);
            self.since = self.since.max(ts);
        }
        self.bytes += size_of_it;
        self.keys.push_back((ts, key));
        // Its place grows by doubling.
        let free = self.keys.capacity() - self.keys.len();
        let more = (self.bytes + free * size_of::<Key>()).saturating_sub(self.charged);
        self.charged += more;
        more
    }

    /// Whether a key of the range was committed after `ts`.
    pub(super) fn any(&self, range: (Bound<&[u8]>, Bound<&[u8]>), ts: Timestamp) -> bool {
        let mut keys = self.keys.iter();
        keys.any(|(at, key)| *at > ts && is_in(range, key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(i: usize, len: usize) -> Box<[u8]> {
        let mut key = vec![0; len];
        key[..8].copy_from_slice(&i.to_be_bytes());
        key.into()
    }

    /// Only the last ones stay, it says how far back it reaches, and it is charged once for its place.
    #[test]
    fn it_holds_the_last_keys() {
        for (len, most) in [(8, KEYS), (1_000, BYTES / size(&[0; 1_000]))] {
            let ts = |i: usize| Timestamp::from_u64(10 + i as u64);
            let mut r = Recent::new(ts(0));
            assert!(r.reaches(ts(0)) && !r.reaches(Timestamp::from_u64(9)));
            let all = (Bound::Unbounded, Bound::Unbounded);
            let mut charged = 0;
            for i in 1..=3 * most {
                r.ask(ts(i - 1));
                charged += r.add(key(i, len), ts(i));
                assert_eq!(r.len(), i.min(most));
                let gone = i.saturating_sub(most);
                assert!(r.reaches(ts(gone)), "{i}");
                assert!(gone == 0 || !r.reaches(ts(gone - 1)), "{i}");
                assert!(r.any(all, ts(i - 1)) && !r.any(all, ts(i)));
            }
            assert_eq!(charged, r.keys.capacity() * size_of::<Key>() + most * len);
            let (from, to) = (key(3 * most - 1, len), key(3 * most, len));
            let range = (Bound::Included(&*from), Bound::Excluded(&*to));
            assert!(r.any(range, ts(3 * most - 2)) && !r.any(range, ts(3 * most - 1)));
        }
    }

    /// It takes no more room than is charged, and says of a key too long for it that it is gone.
    #[test]
    fn it_grows_no_further() {
        let ts = Timestamp::from_u64;
        let mut r = Recent::new(ts(0));
        for len in [8, 60, 103] {
            r = Recent::new(ts(0));
            let mut charged = 0;
            for i in 0..2 * KEYS {
                r.ask(ts(0));
                charged += r.add(key(i, len), ts(1));
                let held = r.keys.capacity() * size_of::<Key>() + r.len() * len;
                assert!(r.keys.capacity() <= KEYS && charged >= held, "{len} {i}");
            }
        }
        assert_eq!(r.add(key(0, BYTES), ts(5)), 0);
        assert!(r.is_on() && r.len() == 0 && r.reaches(ts(5)) && !r.reaches(ts(4)));
    }

    /// One that comes late with an old timestamp takes nothing back that it says of those gone before.
    #[test]
    fn it_reaches_back_to_the_newest_that_is_gone() {
        let ts = Timestamp::from_u64;
        let mut r = Recent::new(ts(1));
        let mut all = vec![];
        for i in 0..3 * KEYS {
            // Prepared long ago, every other one.
            let at = 2 + if i % 2 == 0 { i } else { i / 2 } as u64;
            r.ask(ts(at));
            r.add(key(i, 8), ts(at));
            all.push(at);
            let gone = all[..=i].len().saturating_sub(KEYS);
            let newest = all[..gone].iter().copied().max().unwrap_or(1);
            assert!(r.reaches(ts(newest)) && !r.reaches(ts(newest - 1)), "{i}");
        }
    }

    #[test]
    fn it_stops_when_nobody_asks_and_begins_anew() {
        let ts = |i: usize| Timestamp::from_u64(i as u64);
        let mut r = Recent::new(ts(0));
        let mut charged = 0;
        for i in 1..=KEYS {
            charged += r.add(key(i, 8), ts(i));
            assert!(r.is_on() && r.reaches(ts(0)));
        }
        assert_eq!(r.add(key(0, 8), ts(KEYS + 1)), 0);
        assert!(!r.is_on() && !r.reaches(Timestamp::MAX) && r.len() == 0);
        let now = 2 * KEYS;
        r.ask(ts(now));
        assert!(r.is_on() && r.reaches(ts(now)) && !r.reaches(ts(now - 1)));
        for i in 1..=KEYS {
            charged += r.add(key(i, 8), ts(now + i));
        }
        assert_eq!(
            charged,
            KEYS * size(&key(0, 8)),
            "its place is charged once"
        );
    }
}
