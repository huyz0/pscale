//! What a transaction wrote in whole sheets: rows and entries that nobody else can have to do with
//! before it commits (decision OQ-109).

use std::ops::Bound;
use std::sync::Arc;

use pscale_bucket::Sheet;

use crate::Write;

/// The most runs: a range looks into each.
const MOST: usize = 64;

/// A row: its key and its value, none if it was deleted.
pub(crate) type Row<'a> = (&'a [u8], Option<&'a [u8]>);

/// A sheet, and how many writes of the transaction came before it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Piece {
    from: u32,
    sheet: Arc<Sheet>,
}

impl Piece {
    fn end(&self) -> usize {
        self.from as usize + self.sheet.len()
    }
}

/// Sheets, in runs that are in rising order of their keys each.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filled {
    runs: Vec<Vec<Piece>>,
    rows: usize,
}

impl Filled {
    /// Whether there is none.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.rows == 0
    }

    /// How many rows there are.
    pub fn rows(&self) -> usize {
        self.rows
    }

    /// Each sheet.
    pub fn sheets(&self) -> impl Iterator<Item = &Arc<Sheet>> {
        self.runs.iter().flatten().map(|p| &p.sheet)
    }

    /// Every row as a write of its own, run by run.
    pub(crate) fn rows_of(&self) -> impl Iterator<Item = Write> {
        let rows = self.sheets().flat_map(|s| s.rows(0, s.len()));
        rows.map(|(key, value)| (key.into(), Some(value.into())))
    }

    /// Whether [`Filled::push`] takes a sheet that starts with `first`.
    pub(crate) fn has_room(&self, first: &[u8]) -> bool {
        self.runs.len() < MOST || self.goes_on(first)
    }

    fn goes_on(&self, first: &[u8]) -> bool {
        let last = self.runs.last().and_then(|r| r.last());
        last.is_some_and(|p| p.sheet.last() < first)
    }

    /// Adds a sheet that comes after `from` writes.
    pub(crate) fn push(&mut self, from: u32, sheet: Arc<Sheet>) {
        if !self.goes_on(sheet.first()) {
            self.runs.push(Vec::new());
        }
        self.rows += sheet.len();
        let runs = self.runs.len() - 1;
        self.runs[runs].push(Piece { from, sheet });
    }

    /// Where `key` is among all writes.
    #[inline]
    pub(crate) fn find(&self, key: &[u8]) -> Option<u32> {
        self.runs.iter().find_map(|run| {
            let piece = run.get(run.partition_point(|p| p.sheet.last() < key))?;
            Some(piece.from + piece.sheet.search(key).ok()? as u32)
        })
    }

    /// Whether it has a row in a range.
    pub(crate) fn meets(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> bool {
        self.strips((start, end), usize::MAX).next().is_some()
    }

    /// The row that is write `at`.
    pub(crate) fn row(&self, at: u32) -> Option<Row<'_>> {
        // The runs are in the order that they were written in, and so are the sheets of each.
        let run = self.runs.partition_point(|r| r[0].from <= at);
        let run = &self.runs[run.checked_sub(1)?];
        let piece = &run[run.partition_point(|p| p.from <= at) - 1];
        let i = (at - piece.from) as usize;
        (i < piece.sheet.len()).then(|| {
            let (key, value) = piece.sheet.row(i);
            (key, Some(value))
        })
    }

    /// The lowest key.
    pub(crate) fn first_key(&self) -> Option<&[u8]> {
        self.runs.iter().map(|r| r[0].sheet.first()).min()
    }

    /// What each run has in the range among the first `mark` writes, if it has something.
    pub(crate) fn strips<'a>(
        &'a self,
        (start, end): (Bound<&'a [u8]>, Bound<&'a [u8]>),
        mark: usize,
    ) -> impl Iterator<Item = Strip<'a>> {
        self.runs.iter().filter_map(move |run| {
            let run = &run[..run.partition_point(|p| (p.from as usize) < mark)];
            let from = match start {
                Bound::Unbounded => 0,
                Bound::Included(k) | Bound::Excluded(k) => {
                    run.partition_point(|p| p.sheet.last() < k)
                }
            };
            let to = match end {
                Bound::Unbounded => run.len(),
                Bound::Included(k) | Bound::Excluded(k) => {
                    run.partition_point(|p| p.sheet.first() <= k)
                }
            };
            let pieces = run.get(from..to)?;
            let last = pieces.last()?;
            let seen = last.sheet.len().min(mark - last.from as usize);
            let to = last.sheet.within(Bound::Unbounded, end).1.min(seen);
            let from = pieces[0].sheet.within(start, Bound::Unbounded).0;
            Strip { pieces, from, to }.tidied()
        })
    }

    /// Only the first `len` writes are left. Returns how many rows that takes away, and the bytes of
    /// their keys and values.
    pub(crate) fn truncate(&mut self, len: usize) -> (usize, usize) {
        let (mut rows, mut bytes) = (0, 0);
        while let Some(run) = self.runs.last_mut() {
            if let Some(piece) = run.pop_if(|p| p.end() > len) {
                rows += piece.sheet.len();
                bytes += piece.sheet.content();
                if let Some(left) = piece.sheet.cut(len.saturating_sub(piece.from as usize)) {
                    rows -= left.len();
                    bytes -= left.content();
                    let sheet = Arc::new(left);
                    run.push(Piece { sheet, ..piece });
                    break;
                }
            } else {
                break;
            }
            if run.is_empty() {
                self.runs.pop();
            }
        }
        self.rows -= rows;
        (rows, bytes)
    }

    /// Takes out the sheets that have one of the rows `gone`, which are in order, and gives `put` the others
    /// of their rows.
    pub(crate) fn take_out(&mut self, gone: &[u32], mut put: impl FnMut(&[u8], &[u8])) {
        for run in &mut self.runs {
            run.retain(|p| {
                let (from, end) = (p.from, p.end() as u32);
                let gone = &gone[gone.partition_point(|g| *g < from)..];
                if gone.first().is_none_or(|g| *g >= end) {
                    return true;
                }
                let rows = (from..end).zip(p.sheet.rows(0, p.sheet.len()));
                let left = rows.filter(|(at, _)| gone.binary_search(at).is_err());
                left.for_each(|(_, (key, value))| put(key, value));
                self.rows -= p.sheet.len();
                false
            });
        }
        self.runs.retain(|r| !r.is_empty());
    }
}

/// Neighbouring rows of one run.
#[derive(Clone, Debug)]
pub(crate) struct Strip<'a> {
    pieces: &'a [Piece],
    /// The first row in the first sheet, and the one behind the last in the last sheet.
    from: usize,
    to: usize,
}

impl<'a> Strip<'a> {
    /// It without sheets at either end that nothing is left of; none if it has no row.
    #[inline]
    fn tidied(mut self) -> Option<Self> {
        loop {
            let (first, last) = (self.pieces.first()?, self.pieces.len() - 1);
            if last == 0 {
                return (self.from < self.to).then_some(self);
            }
            if self.from >= first.sheet.len() {
                (self.pieces, self.from) = (&self.pieces[1..], 0);
            } else if self.to == 0 {
                self.pieces = &self.pieces[..last];
                self.to = self.pieces[last - 1].sheet.len();
            } else {
                return Some(self);
            }
        }
    }

    pub(crate) fn first(&self) -> Row<'a> {
        let (key, value) = self.pieces[0].sheet.row(self.from);
        (key, Some(value))
    }

    pub(crate) fn last(&self) -> &'a [u8] {
        self.pieces[self.pieces.len() - 1].sheet.row(self.to - 1).0
    }

    /// Goes on to its second row, if there is one.
    #[inline]
    pub(crate) fn advance(&mut self) -> bool {
        self.from += 1;
        let end = match self.pieces {
            [_] => self.to,
            pieces => pieces[0].sheet.len(),
        };
        if self.from < end {
            return true;
        }
        let left = self.clone().tidied();
        left.map(|s| *self = s).is_some()
    }

    /// It without its last row.
    pub(crate) fn before_last(mut self) -> Option<Self> {
        self.to -= 1;
        self.tidied()
    }

    /// Every row.
    pub(crate) fn rows(self) -> impl Iterator<Item = Row<'a>> {
        let last = self.pieces.len() - 1;
        let pieces = self.pieces.iter().enumerate();
        pieces.flat_map(move |(i, p)| {
            let from = if i == 0 { self.from } else { 0 };
            let to = if i == last { self.to } else { p.sheet.len() };
            p.sheet
                .rows(from, to)
                .map(|(key, value)| (key, Some(value)))
        })
    }
}
