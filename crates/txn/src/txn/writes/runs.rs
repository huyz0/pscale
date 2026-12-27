//! Parts of a write set that are in key order by themselves, and ranges over them.

use std::iter::Peekable;
use std::ops::Bound;

use smallvec::SmallVec;

use super::{Logged, NONE, WriteSet, is_after, is_before};
use crate::filled::{Row, Strip};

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

/// Neighbours in key order: some of a run in the log, or of one of sheets.
#[derive(Clone, Debug)]
pub(super) enum Run<'a> {
    Log(&'a [Logged]),
    Sheets(Strip<'a>),
}

fn row(l: &Logged) -> Row<'_> {
    (&l.write.0, l.write.1.as_deref())
}

impl<'a> Run<'a> {
    #[inline]
    fn first(&self) -> Option<Row<'a>> {
        match self {
            Run::Log(log) => log.first().map(row),
            Run::Sheets(s) => Some(s.first()),
        }
    }

    pub(super) fn last(&self) -> Option<&'a [u8]> {
        match self {
            Run::Log(log) => log.last().map(|l| &*l.write.0),
            Run::Sheets(s) => Some(s.last()),
        }
    }

    /// Takes the first row away.
    #[inline]
    fn drop_first(&mut self) {
        match self {
            Run::Log(log) => *log = log.get(1..).unwrap_or_default(),
            Run::Sheets(s) => {
                if !s.advance() {
                    *self = Run::Log(&[]);
                }
            }
        }
    }

    /// Takes the last row away.
    pub(super) fn drop_last(&mut self) {
        *self = match self {
            Run::Log([before @ .., _]) => Run::Log(before),
            Run::Log([]) => Run::Log(&[]),
            Run::Sheets(s) => s.clone().before_last().map_or(Run::Log(&[]), Run::Sheets),
        }
    }

    fn rows(self) -> impl Iterator<Item = Row<'a>> {
        let (log, sheets) = match self {
            Run::Log(log) => (log, None),
            Run::Sheets(s) => (&[][..], Some(s)),
        };
        let sheets = sheets.into_iter().flat_map(Strip::rows);
        log.iter().map(row).chain(sheets)
    }
}

/// What a range has of each part, each in key order.
pub(super) struct Parts<'a, O: Iterator<Item = Row<'a>>> {
    /// Keys that are in no run, or were written again since.
    ordered: Peekable<O>,
    runs: SmallVec<[Run<'a>; 4]>,
}

impl<'a, O: Iterator<Item = Row<'a>>> Iterator for Parts<'a, O> {
    type Item = Row<'a>;

    #[inline]
    fn next(&mut self) -> Option<Row<'a>> {
        if let [run] = &mut self.runs[..]
            && self.ordered.peek().is_none()
        {
            let first = run.first()?;
            run.drop_first();
            return Some(first);
        }
        let runs = self.runs.iter().enumerate();
        let firsts = runs.filter_map(|(i, r)| Some((i, r.first()?)));
        let lowest = firsts.min_by(|a, b| a.1.0.cmp(b.1.0));
        let Some((i, first)) = lowest else {
            return self.ordered.next();
        };
        let order = self.ordered.peek();
        let order = order.map(|o| o.0.cmp(first.0));
        // Of a key that is in both the ordered write is the newer one.
        if order.is_none_or(|o| o.is_ge()) {
            self.runs[i].drop_first();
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
    pub(super) fn in_runs<'a>(
        &'a self,
        (start, end): Range<'a>,
        mark: usize,
    ) -> SmallVec<[Run<'a>; 4]> {
        let strips = self.filled.strips((start, end), mark).map(Run::Sheets);
        let mark = self.logged(mark);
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
        let within = within.filter(|r| !r.is_empty()).map(Run::Log);
        within.chain(strips).collect()
    }

    /// Keys written, in key order, with their latest value among the first `mark` writes. The
    /// writes must be in order ([`WriteSet::put_in_order`]).
    pub(crate) fn range<'a>(
        &'a self,
        start: Bound<&'a [u8]>,
        end: Bound<&'a [u8]>,
        mark: usize,
    ) -> impl Iterator<Item = Row<'a>> + 'a {
        debug_assert!(self.is_ordered(), "nobody put the writes in order");
        let range = crate::engine::bounds_or_empty(start, end);
        let ordered = self.order.as_ref().map(|o| o.range::<[u8], _>(range));
        let ordered = ordered.into_iter().flatten();
        let ordered = ordered.filter_map(move |(_, &at)| self.below(at, mark));
        Parts {
            ordered: ordered.peekable(),
            runs: self.in_runs(range, mark),
        }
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
        let again = |key: &[u8]| order.is_some_and(|o| o.contains_key(key));
        let runs = self.in_runs(range, usize::MAX);
        let mut once = runs.into_iter().flat_map(Run::rows);
        if once.any(|(key, value)| finds(value) && !again(key)) {
            return true;
        }
        let ordered = order.map(|o| o.range::<[u8], _>(range));
        for (_, &newest) in ordered.into_iter().flatten() {
            let (mut at, mut later) = (newest, usize::MAX);
            while let Some(((_, value), prev)) = Some(at)
                .filter(|at| *at != NONE)
                .and_then(|at| self.write(at))
            {
                // A mark from just after it to just before the later one.
                let mark = marks.partition_point(|m| *m <= at as usize);
                let is_kept = marks.get(mark).is_some_and(|m| *m <= later);
                if is_kept && finds(value) {
                    return true;
                }
                (at, later) = (prev, at as usize);
            }
        }
        false
    }
}
