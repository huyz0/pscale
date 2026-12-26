//! Parts of a write set that are in key order by themselves, and ranges over them.

use std::iter::Peekable;
use std::ops::Bound;

use smallvec::SmallVec;

use super::{Logged, NONE, WriteSet, is_after, is_before};

/// The most runs: a range looks into each.
const MOST: usize = 64;

/// Where each run begins and ends, in the order in which they were written.
#[derive(Debug, Default)]
pub(super) struct Runs(Vec<(u32, u32)>);

impl Runs {
    pub(super) fn has_room(&self) -> bool {
        self.0.len() < MOST
    }

    pub(super) fn push(&mut self, from: usize, to: usize) {
        self.0.push((from as u32, to as u32));
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        self.0.iter().map(|(a, b)| (*a as usize, *b as usize))
    }

    /// Those that begin at `at` or later.
    pub(super) fn from(&self, at: usize) -> impl Iterator<Item = (usize, usize)> + '_ {
        self.iter().skip_while(move |(from, _)| *from < at)
    }

    /// Only the first `len` writes are left.
    pub(super) fn truncate(&mut self, len: usize) {
        self.0.retain_mut(|(from, to)| {
            *to = (*to).min(len as u32);
            from < to
        });
    }
}

type Range<'a> = (Bound<&'a [u8]>, Bound<&'a [u8]>);

/// What a range has of each part, each in key order.
pub(super) struct Parts<'a, O: Iterator<Item = &'a Logged>> {
    /// Keys that are in no run, or were written again since.
    ordered: Peekable<O>,
    runs: SmallVec<[&'a [Logged]; 4]>,
}

impl<'a, O: Iterator<Item = &'a Logged>> Iterator for Parts<'a, O> {
    type Item = &'a Logged;

    #[inline]
    fn next(&mut self) -> Option<&'a Logged> {
        let runs = self.runs.iter().enumerate();
        let firsts = runs.filter_map(|(i, r)| Some((i, r.first()?)));
        let lowest = firsts.min_by(|a, b| a.1.write.0.cmp(&b.1.write.0));
        let Some((i, first)) = lowest else {
            return self.ordered.next();
        };
        let order = self.ordered.peek();
        let order = order.map(|o| o.write.0.cmp(&first.write.0));
        // Of a key that is in both the ordered write is the newer one.
        if order.is_none_or(|o| o.is_ge()) {
            self.runs[i] = &self.runs[i][1..];
        }
        match order {
            Some(o) if o.is_le() => self.ordered.next(),
            _ => Some(first),
        }
    }
}

impl WriteSet {
    /// What each run, and the tail, has in the range among the first `mark` writes; runs that have nothing
    /// there are left out.
    pub(super) fn in_runs(&self, (start, end): Range<'_>, mark: usize) -> SmallVec<[&[Logged]; 4]> {
        let parts = self.runs.iter().chain([(self.tail, self.log.len())]);
        let within = parts.map(|(from, to)| {
            let seen = &self.log[from..mark.clamp(from, to)];
            let is_out = |l: &Logged| is_after(&l.write.0, end);
            if seen.last().is_none_or(|l| is_before(&l.write.0, start)) || is_out(&seen[0]) {
                return &[][..];
            }
            let a = seen.partition_point(|l| is_before(&l.write.0, start));
            let b = seen.partition_point(|l| !is_out(l));
            &seen[a..b.max(a)]
        });
        within.filter(|r| !r.is_empty()).collect()
    }

    /// Keys written, in key order, with their latest value among the first `mark` writes. The
    /// writes must be in order ([`WriteSet::put_in_order`]).
    pub(crate) fn range<'a>(
        &'a self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        mark: usize,
    ) -> impl Iterator<Item = (&'a [u8], Option<&'a [u8]>)> + 'a {
        debug_assert!(self.is_ordered(), "nobody put the writes in order");
        let range = crate::engine::bounds_or_empty(start, end);
        let ordered = self.order.as_ref().map(|o| o.range::<[u8], _>(range));
        let ordered = ordered.into_iter().flatten();
        let ordered = ordered.filter_map(move |(_, &at)| Some(&self.log[self.below(at, mark)?]));
        let parts = Parts {
            ordered: ordered.peekable(),
            runs: self.in_runs(range, mark),
        };
        parts.map(|l| (&*l.write.0, l.write.1.as_deref()))
    }

    /// Whether `finds` says so of a write in the range that is its key's newest among the first writes, as many as
    /// one of `marks` says. These rise. The writes must be in order ([`WriteSet::put_in_order`]).
    pub(crate) fn any_kept(
        &self,
        (start, end): Range<'_>,
        marks: &[usize],
        mut finds: impl FnMut(Option<&[u8]>) -> bool,
    ) -> bool {
        let range = crate::engine::bounds_or_empty(start, end);
        let order = self.order.as_ref();
        let again = |l: &Logged| order.is_some_and(|o| o.contains_key(&l.write.0));
        let runs = self.in_runs(range, usize::MAX);
        let mut once = runs.iter().flat_map(|r| r.iter());
        if once.any(|l| finds(l.write.1.as_deref()) && !again(l)) {
            return true;
        }
        let ordered = order.map(|o| o.range::<[u8], _>(range));
        for (_, &newest) in ordered.into_iter().flatten() {
            let (mut at, mut later) = (newest, usize::MAX);
            while at != NONE {
                let Logged { write, prev, .. } = &self.log[at as usize];
                // A mark from just after it to just before the later one.
                let mark = marks.partition_point(|m| *m <= at as usize);
                let is_kept = marks.get(mark).is_some_and(|m| *m <= later);
                if is_kept && finds(write.1.as_deref()) {
                    return true;
                }
                (at, later) = (*prev, at as usize);
            }
        }
        false
    }
}
