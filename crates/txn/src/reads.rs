//! What a SERIALIZABLE transaction of a spread database read in one group (decision OQ-79): ranges of
//! keys that neither overlap nor touch, in key order, a point read among them. Past
//! [`MAX_READ_BYTES`] neighbours are joined, so it covers more than was read and never less.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ops::Bound;

use crate::Write;

/// The most bytes a record has of what was read, but for a few ranges of very long keys.
pub const MAX_READ_BYTES: usize = 64 << 10;

/// Bytes a range takes in a record beside its keys, at most.
const RANGE_BYTES: usize = 9;
/// Bytes a range takes in memory beside its keys.
const RANGE_OVERHEAD: usize = 48;

/// Where a range ends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum End {
    /// With its first key, the only one.
    Itself,
    /// Before this key.
    Before(Box<[u8]>),
    /// Never.
    Open,
}

/// The first key past a range: `Key(k, true)` is the one right after `k`.
#[derive(Clone, Copy, Debug)]
enum Limit<'a> {
    Key(&'a [u8], bool),
    Open,
}

impl Limit<'_> {
    /// Whether a range from `start` on begins before this or right at it.
    fn reaches(self, start: &[u8]) -> bool {
        match self {
            Limit::Open => true,
            // The key right after `k` is `k` and a zero.
            Limit::Key(k, after) => k >= start || (after && start.strip_prefix(k) == Some(&[0])),
        }
    }

    fn is_above(self, key: &[u8]) -> bool {
        match self {
            Limit::Open => true,
            Limit::Key(k, after) => k > key || (after && k == key),
        }
    }

    /// Whether it is further than `other`; it may say so of two that are the same key.
    fn is_past(self, other: Self) -> bool {
        match (self, other) {
            (_, Limit::Open) => false,
            (Limit::Open, _) => true,
            (Limit::Key(a, x), Limit::Key(b, y)) => (a, x) > (b, y),
        }
    }
}

fn limit<'a>(start: &'a [u8], end: &'a End) -> Limit<'a> {
    match end {
        End::Itself => Limit::Key(start, true),
        End::Before(k) => Limit::Key(k, false),
        End::Open => Limit::Open,
    }
}

/// The end of a range from `start` with this limit.
fn end_at(start: &[u8], limit: Limit<'_>) -> End {
    match limit {
        Limit::Open => End::Open,
        Limit::Key(k, true) if k == start => End::Itself,
        Limit::Key(k, true) => End::Before(after(k)),
        Limit::Key(k, false) if k.strip_prefix(start) == Some(&[0]) => End::Itself,
        Limit::Key(k, false) => End::Before(Box::from(k)),
    }
}

/// The key right after `key`.
fn after(key: &[u8]) -> Box<[u8]> {
    [key, &[0]].concat().into()
}

fn range_bytes(start: &[u8], end: &End) -> usize {
    let end = match end {
        End::Before(k) => k.len(),
        End::Itself | End::Open => 0,
    };
    RANGE_BYTES + start.len() + end
}

type Range<'a> = (Bound<&'a [u8]>, Bound<&'a [u8]>);

/// The first key of a range that starts so.
fn first_from(start: Bound<&[u8]>) -> Cow<'_, [u8]> {
    match start {
        Bound::Included(k) => k.into(),
        Bound::Excluded(k) => after(k).into_vec().into(),
        Bound::Unbounded => Cow::default(),
    }
}

fn bounds<'a>(start: &'a [u8], end: &'a End) -> Range<'a> {
    let to = match end {
        End::Itself => Bound::Included(start),
        End::Before(k) => Bound::Excluded(&**k),
        End::Open => Bound::Unbounded,
    };
    (Bound::Included(start), to)
}

/// See the module.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reads {
    ranges: BTreeMap<Box<[u8]>, End>,
    bytes: usize,
}

impl Reads {
    /// How many ranges there are.
    pub(crate) fn len(&self) -> usize {
        self.ranges.len()
    }

    /// Bytes to charge for it.
    pub fn memory(&self) -> usize {
        self.bytes + self.ranges.len() * RANGE_OVERHEAD
    }

    /// The first key of the first range.
    pub fn first_key(&self) -> Option<&[u8]> {
        self.ranges.keys().next().map(|k| &**k)
    }

    /// Whether `key` was read, or something close to it.
    pub fn covers(&self, key: &[u8]) -> bool {
        let to = (Bound::Unbounded, Bound::Included(key));
        let last = self.ranges.range::<[u8], _>(to).next_back();
        last.is_some_and(|(start, end)| limit(start, end).is_above(key))
    }

    /// Whether a key of `writes`, which are in key order, was read. The fewer of the two are gone through.
    pub(crate) fn covers_any(&self, writes: &[Write]) -> bool {
        if writes.len() <= self.ranges.len() {
            return writes.iter().any(|(k, _)| self.covers(k));
        }
        self.ranges.iter().any(|(start, end)| {
            let at = writes.partition_point(|(k, _)| **k < **start);
            let first = writes.get(at);
            first.is_some_and(|(k, _)| limit(start, end).is_above(k))
        })
    }

    /// The bounds of each range, in key order.
    pub fn bounds(&self) -> impl Iterator<Item = Range<'_>> {
        self.iter().map(|(start, end)| bounds(start, end))
    }

    /// The bounds of the range that has the first key from `start` on, if that was read.
    pub(crate) fn around(&self, start: Bound<&[u8]>) -> Option<Range<'_>> {
        let key = &*first_from(start);
        let to = (Bound::Unbounded, Bound::Included(key));
        let (start, end) = self.ranges.range::<[u8], _>(to).next_back()?;
        (limit(start, end).is_above(key)).then(|| bounds(start, end))
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&[u8], &End)> {
        self.ranges.iter().map(|(start, end)| (&**start, end))
    }

    /// Adds a key.
    pub fn point(&mut self, key: &[u8]) {
        self.add(key, Limit::Key(key, true));
    }

    /// Adds a range. One without a start begins with the first key of all.
    pub fn range(&mut self, start: Bound<&[u8]>, end: Bound<&[u8]>) {
        let end = match end {
            Bound::Included(k) => Limit::Key(k, true),
            Bound::Excluded(k) => Limit::Key(k, false),
            Bound::Unbounded => Limit::Open,
        };
        let start = first_from(start);
        // Else no key is in it.
        if end.is_above(&start) {
            self.add(&start, end);
        }
    }

    /// Adds the keys from `start` to before `to`, of which there is one at least.
    fn add(&mut self, start: &[u8], to: Limit<'_>) {
        let before = (Bound::Unbounded, Bound::Included(start));
        let before = self.ranges.range::<[u8], _>(before).next_back();
        let before = before.filter(|(s, e)| limit(s, e).reaches(start));
        let mut first: Box<[u8]> = Box::from(start);
        let mut end = end_at(start, to);
        if let Some((s, e)) = before {
            // As nearly always when a key is read again.
            if !to.is_past(limit(s, e)) {
                return;
            }
            first.clone_from(s);
            end = end_at(s, to);
        }
        // Those it touches or goes over.
        loop {
            let from = (Bound::Included(&*first), Bound::Unbounded);
            let mut next = self.ranges.range::<[u8], _>(from);
            let Some((s, _)) = next.next().filter(|(s, _)| limit(&first, &end).reaches(s)) else {
                break;
            };
            let s = s.clone();
            let e = self.ranges.remove(&s).expect("just seen");
            self.bytes -= range_bytes(&s, &e);
            if limit(&s, &e).is_past(limit(&first, &end)) {
                end = end_at(&first, limit(&s, &e));
            }
        }
        self.bytes += range_bytes(&first, &end);
        self.ranges.insert(first, end);
        if self.bytes > MAX_READ_BYTES {
            while self.bytes > MAX_READ_BYTES / 2 && self.ranges.len() > 1 {
                self.join();
            }
        }
    }

    /// Joins about as many neighbours as it takes to free half of the bytes, one pair at least if more are held, those first whose keys have the most in
    /// common: a table's rows before two tables.
    fn join(&mut self) {
        let all: Vec<(Box<[u8]>, End)> = std::mem::take(&mut self.ranges).into_iter().collect();
        let mut gaps: Vec<(usize, usize)> = Vec::with_capacity(all.len());
        for i in 1..all.len() {
            let last = match &all[i - 1] {
                (k, End::Itself) => k,
                (_, End::Before(k)) => k,
                (_, End::Open) => unreachable!("it is the last"),
            };
            let same = last.iter().zip(&all[i].0).take_while(|(a, b)| a == b);
            gaps.push((same.count(), i));
        }
        gaps.sort_unstable_by(|a, b| b.cmp(a));
        let mut joined = vec![false; all.len()];
        for (_, i) in gaps {
            if self.bytes <= MAX_READ_BYTES / 2 {
                break;
            }
            joined[i] = true;
            // About: what is before it may have to name its end now.
            self.bytes = self.bytes.saturating_sub(RANGE_BYTES + all[i].0.len());
        }
        let mut out: Vec<(Box<[u8]>, End)> = Vec::with_capacity(all.len());
        for (i, (start, end)) in all.into_iter().enumerate() {
            match out.last_mut().filter(|_| joined[i]) {
                Some(last) => last.1 = end_at(&last.0, limit(&start, &end)),
                None => out.push((start, end)),
            }
        }
        self.bytes = out.iter().map(|(s, e)| range_bytes(s, e)).sum();
        self.ranges = out.into_iter().collect();
    }

    /// From a record: none unless the ranges are in order and apart.
    pub(crate) fn from_ranges(all: Vec<(Box<[u8]>, End)>) -> Option<Self> {
        let whole = all.iter().all(|(s, e)| match e {
            End::Before(k) => s < k,
            End::Itself | End::Open => true,
        });
        let apart = all.windows(2).all(|w| {
            let (a, b) = (limit(&w[0].0, &w[0].1), &w[1].0);
            w[0].0 < *b && !a.reaches(b)
        });
        let bytes = all.iter().map(|(s, e)| range_bytes(s, e)).sum();
        (whole && apart).then(|| Reads {
            ranges: all.into_iter().collect(),
            bytes,
        })
    }
}

#[cfg(test)]
mod tests;
