//! Stretches of keys that have no live row (decision OQ-110). A scan that walked over many deleted rows
//! notes them, and the next one goes around: what a queue needs, whose first row lies behind all that
//! were taken.
//!
//! A stretch says something about the data, not about where it lies: every snapshot at or above its
//! timestamp finds no row there, until a commit puts one. So it outlives folds, merges and new files, and
//! only a put changes it.

use std::collections::BTreeMap;
use std::ops::Bound;

use pscale_clock::Timestamp;
use pscale_sst::KeyRange;

/// The most stretches kept for a bucket.
const MOST: usize = 64;

/// The dead entries from which on a scan remembers where they began.
const BEGINS: u64 = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Stretch {
    end: Vec<u8>,
    /// The oldest snapshot it is true for.
    from: Timestamp,
    /// Entries that were walked over in it, about.
    passed: u64,
}

/// The stretches of one bucket, apart from each other.
#[derive(Debug, Default)]
pub struct Gone(BTreeMap<Vec<u8>, Stretch>);

impl Gone {
    /// Whether there is none, as in most buckets.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Forgets all of them.
    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// The first part of `range` that a snapshot at `ts` finds no row in, of those that `usable` lets
    /// pass.
    pub fn first_in(
        &self,
        range: &KeyRange,
        ts: Timestamp,
        usable: impl Fn(&KeyRange) -> bool,
    ) -> Option<KeyRange> {
        let start = &range.start[..];
        let before = self
            .0
            .range::<[u8], _>((Bound::Unbounded, Bound::Included(start)));
        let after = (Bound::Excluded(start), Bound::Unbounded);
        let before = before.last().filter(|(_, s)| *s.end > *start);
        let all = before.into_iter().chain(self.0.range::<[u8], _>(after));
        all.take_while(|(k, _)| range.end.as_ref().is_none_or(|e| *k < e))
            .filter(|(_, s)| s.from <= ts)
            .map(|(k, s)| range.intersect(&KeyRange::new(k, &s.end)))
            .find(|gone| !gone.is_empty() && usable(gone))
    }

    /// The first stretch that ends after `key`, whichever snapshots it is true for.
    pub fn next_after(&self, key: &[u8]) -> Option<KeyRange> {
        let upto = (Bound::Unbounded, Bound::Included(key));
        let before = self.0.range::<[u8], _>(upto).next_back();
        let after = (Bound::Excluded(key), Bound::Unbounded);
        let before = before.filter(|(_, s)| *s.end > *key);
        let (k, s) = before.or_else(|| self.0.range::<[u8], _>(after).next())?;
        Some(KeyRange::new(k, &s.end))
    }

    /// Notes that no snapshot at or above `from` finds a row in `range`, where a scan passed
    /// `passed` entries. It becomes one with those it meets or touches. One without an end isn't kept.
    pub fn note(&mut self, range: KeyRange, from: Timestamp, passed: u64) {
        let KeyRange { mut start, end } = range;
        let Some(mut end) = end.filter(|e| *e > start) else {
            return;
        };
        let (mut from, mut passed) = (from, passed);
        while let Some((s, other)) = self.0.range(..=end.clone()).next_back()
            && other.end >= start
        {
            let s = s.clone();
            let other = self.0.remove(&s).expect("just seen");
            start = start.min(s);
            end = end.max(other.end);
            from = from.max(other.from);
            passed = passed.saturating_add(other.passed);
        }
        self.0.insert(start, Stretch { end, from, passed });
        self.keep_most();
    }

    /// A commit put a row at `key`.
    #[inline]
    pub fn put(&mut self, key: &[u8]) {
        if !self.is_empty() {
            self.cut(key);
        }
    }

    fn cut(&mut self, key: &[u8]) {
        let upto = (Bound::Unbounded, Bound::Included(key));
        let Some((start, s)) = self.0.range_mut::<[u8], _>(upto).next_back() else {
            return;
        };
        if *s.end <= *key {
            return;
        }
        // Nobody counted where in it the entries lay. Most rows come behind others: what follows
        // them there is seldom much, and is let go of when it is cut again and again.
        let behind = s.passed / 8;
        s.passed -= behind;
        let after = [key, &[0]].concat();
        let rest = Stretch {
            end: std::mem::replace(&mut s.end, key.to_vec()),
            passed: behind,
            ..*s
        };
        if **start == *key {
            self.0.remove(key);
        }
        if after < rest.end && behind > 0 {
            self.0.insert(after, rest);
        }
        self.keep_most();
    }

    /// Lets go of the one that saves least, if there are too many.
    fn keep_most(&mut self) {
        if self.0.len() > MOST
            && let Some((least, _)) = self.0.iter().min_by_key(|(_, s)| s.passed)
        {
            let least = least.clone();
            self.0.remove(&least);
        }
    }
}

/// Counts the entries in a row that are no rows.
#[derive(Debug, Default)]
pub(crate) struct Dead {
    passed: u64,
    /// The key of the [`BEGINS`]th of them.
    began: Vec<u8>,
}

impl Dead {
    /// One more, of `key`.
    #[inline]
    pub(crate) fn pass(&mut self, key: &[u8]) {
        self.passed += 1;
        if self.passed == BEGINS {
            self.begin(key);
        }
    }

    #[cold]
    #[inline(never)]
    fn begin(&mut self, key: &[u8]) {
        self.began.clear();
        self.began.extend_from_slice(key);
    }

    #[inline]
    pub(crate) fn is_some(&self) -> bool {
        self.passed > 0
    }

    /// How many there were in a row, and the key of one of the first; `last` is that of the last. None if
    /// `trail` needn't know: they are few, as where rows were written twice, and it `ends` with them.
    pub(crate) fn take<'a>(
        &'a mut self,
        last: &'a [u8],
        ends: bool,
        trail: &Trail,
    ) -> Option<(u64, &'a [u8])> {
        let n = self.passed;
        let known = trail.is_on() || (trail.least > 0 && n >= BEGINS.min(trail.least));
        if known || ends {
            self.passed = 0;
        }
        known.then_some((n, if n < BEGINS { last } else { &self.began }))
    }
}

/// A stretch that a scan found dead at its snapshot, and how many entries it passed there.
pub type Passed = (KeyRange, u64);

/// What a scan passed since the last row it gave.
#[derive(Debug, Default)]
pub struct Trail {
    /// So many make a stretch; 0: none does.
    least: u64,
    passed: u64,
    /// Where they began, once they are some.
    start: Option<Vec<u8>>,
    /// The scan gave a row.
    begun: bool,
    /// And passed nothing since.
    quiet: bool,
    /// They follow a stretch that is known, and half as many add to it.
    beside: bool,
    /// How often it said that something is worth noting: no more than are kept.
    noted: usize,
}

impl Trail {
    /// `least` dead entries in a row are worth to be noted; for 0 none are.
    #[inline]
    pub fn note_from(&mut self, least: u32) {
        self.least = least.into();
    }

    /// The scan passed `n` entries that are no rows for it, of `key` and after it. If it
    /// gave no row before, it found none since `scan`, where it began.
    // Out of the way of scans over rows.
    #[inline(never)]
    pub fn pass(&mut self, n: u64, key: &[u8], scan: Bound<&[u8]>) {
        self.passed += n;
        self.quiet = false;
        if self.start.is_none() && (!self.begun || self.passed >= BEGINS.min(self.least)) {
            // They may be older versions of the row given last.
            let after = if self.begun {
                Bound::Excluded(key)
            } else {
                scan
            };
            self.start = Some(match after {
                Bound::Included(k) => k.to_vec(),
                Bound::Excluded(k) => [k, &[0]].concat(),
                Bound::Unbounded => Vec::new(),
            });
        }
    }

    /// The scan goes around a stretch that is known, which begins at `start`.
    pub fn around(&mut self, start: &[u8]) {
        self.start.get_or_insert_with(|| start.to_vec());
        self.beside = true;
        self.quiet = false;
    }

    /// It is to be told of some that the scan passed ahead of what it gives.
    pub(crate) fn expect(&mut self) {
        self.quiet = false;
    }

    /// Whether [`Trail::row`] is to be told of the next row: it changes nothing otherwise.
    #[inline]
    pub fn is_on(&self) -> bool {
        !self.quiet
    }

    /// The scan came to a row at `key`, or to its end there: what it passed before, if that is worth
    /// noting.
    #[inline(never)]
    pub fn row(&mut self, key: &[u8]) -> Option<Passed> {
        (self.begun, self.quiet) = (true, true);
        if self.start.is_none() {
            self.passed = 0;
            return None;
        }
        let half = std::mem::take(&mut self.beside);
        let least = if half {
            self.least.div_ceil(2)
        } else {
            self.least
        };
        let (passed, start) = (std::mem::take(&mut self.passed), self.start.take());
        let worth = self.least > 0 && passed >= least && self.noted < MOST;
        let range = start.filter(|s| worth && **s < *key)?;
        self.noted += 1;
        Some((KeyRange::new(&range, key), passed))
    }
}

#[cfg(test)]
mod tests;
