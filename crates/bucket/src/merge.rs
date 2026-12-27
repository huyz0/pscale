//! A range scan over memory and files.
//!
//! It goes chunk by chunk. For each, the engine copies the memory part (what the transaction
//! sees there, its own writes included, deletes too) into the scan's [`Chunk`] and hands over
//! the bucket's view, in one step; the scan then merges the two outside the engine. Memory and
//! files are taken together each time (decision OQ-58), so a long scan pins neither, and a fold
//! that moves rows from one to the other between chunks loses none.

use std::cmp::Ordering;
use std::ops::{Bound, Range};
use std::sync::Arc;

use bytes::Bytes;
use pscale_clock::Timestamp;
use pscale_sst::block::Key;
use pscale_sst::entry::cmp_key;
use pscale_sst::{KeyRange, Result};

use crate::cursor::{At, Cursor};
use crate::gone::{Passed, Trail};
use crate::view::View;

mod chunk;

use chunk::Kind;
pub use chunk::{CHUNK_BYTES, CHUNK_PASSED, CHUNK_ROWS, Chunk};

/// Which side the current row is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Memory,
    Files,
}

/// A scan of one key range at one snapshot over memory and files.
#[derive(Debug)]
pub struct MergeScan {
    /// What later chunks have left to cover; none after the last.
    rest: Option<KeyRange>,
    ts: Timestamp,
    chunk: Chunk,
    /// The next memory row.
    at: usize,
    cursor: Option<Cursor>,
    /// The cursor is on a row not returned yet.
    held: bool,
    /// The cursor is past its last row.
    dry: bool,
    row: Option<Side>,
    whole: bool,
    /// What the cursor's range ends with.
    until: Option<Vec<u8>>,
    trail: Trail,
    /// What the trail gave last.
    gone: Option<Passed>,
}

impl MergeScan {
    /// A scan of `range` at snapshot `ts`, before its first chunk.
    pub fn new(range: KeyRange, ts: Timestamp) -> Self {
        MergeScan {
            rest: (!range.is_empty()).then_some(range),
            ts,
            chunk: Chunk::default(),
            at: 0,
            cursor: None,
            held: false,
            dry: false,
            row: None,
            whole: false,
            until: None,
            trail: Trail::default(),
            gone: None,
        }
    }

    /// The same scan, sure to go to its end ([`Cursor::whole`]).
    pub fn whole(mut self) -> Self {
        self.whole = true;
        self
    }

    /// The same with at most `rows` rows of memory a chunk.
    pub fn with_chunk_rows(mut self, rows: usize) -> Self {
        self.chunk.rows = rows.max(1);
        self
    }

    /// [`MergeScan::with_chunk_rows`] from the next chunk on.
    pub fn set_chunk_rows(&mut self, rows: usize) {
        self.chunk.rows = rows.clamp(1, CHUNK_ROWS);
    }

    /// The snapshot.
    pub fn ts(&self) -> Timestamp {
        self.ts
    }

    /// The files the current chunk reads; none if it has none.
    pub fn files(&self) -> Option<&Arc<View>> {
        self.cursor.as_ref().map(Cursor::view)
    }

    /// The keys the next chunk starts from and may reach to; none once the scan is over.
    pub fn rest(&self) -> Option<&KeyRange> {
        self.rest.as_ref()
    }

    /// Starts the next chunk: `fill` pushes the memory part of the range it is given, in key
    /// order, until the range or the chunk ends, and returns the bucket's view as of the same
    /// moment (none: the bucket has no files).
    pub fn chunk<E>(
        &mut self,
        fill: impl FnOnce(&KeyRange, &mut Chunk) -> std::result::Result<Option<Arc<View>>, E>,
    ) -> std::result::Result<(), E> {
        self.chunk.clear();
        (self.at, self.row) = (0, None);
        let Some(rest) = &self.rest else {
            return Ok(());
        };
        let view = fill(rest, &mut self.chunk)?;
        self.trail.note_from(self.chunk.noted);
        let gone = self.chunk.gone.as_ref();
        let until = gone.map_or(rest.end.as_ref(), |g| Some(&g.start));
        let same = match (&self.cursor, &view) {
            (Some(c), Some(v)) => Arc::ptr_eq(c.view(), v) && self.until.as_ref() == until,
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.until = until.cloned();
            let range = KeyRange {
                start: rest.start.clone(),
                end: self.until.clone(),
            };
            self.cursor = view.map(|v| {
                let c = Cursor::new(v, range, self.ts);
                if self.whole { c.whole() } else { c }
            });
            (self.held, self.dry) = (false, false);
        }
        Ok(())
    }

    /// Moves to the next live row of the chunk. [`At::End`] is the chunk's end: the scan's too
    /// if nothing is left ([`MergeScan::rest`]).
    pub fn advance(&mut self) -> Result<At> {
        if self.row.take() == Some(Side::Files) {
            self.held = false;
        }
        if self.cursor.as_ref().is_some_and(Cursor::is_paused) {
            return Ok(At::Fill);
        }
        loop {
            if !self.held
                && !self.dry
                && let Some(c) = &mut self.cursor
            {
                let at = c.advance()?;
                if c.has_passed() {
                    self.passed_in_files(at);
                }
                match at {
                    At::Row => self.held = true,
                    At::Fill => return Ok(At::Fill),
                    At::End => self.dry = true,
                }
            }
            let file = match &self.cursor {
                Some(c) if self.held => Some(c.row().0),
                _ => None,
            };
            let side = match (self.chunk.key(self.at), file) {
                (None, Some(_)) if !self.chunk.cut => Side::Files,
                (None, _) => {
                    self.end_chunk();
                    return Ok(At::End);
                }
                (Some(_), None) => Side::Memory,
                (Some(m), Some(f)) => match cmp_key(m, f) {
                    Ordering::Less => Side::Memory,
                    Ordering::Greater => Side::Files,
                    Ordering::Equal if self.chunk.slots[self.at].kind == Kind::Unseen => {
                        self.at += 1;
                        Side::Files
                    }
                    Ordering::Equal => {
                        // Memory's version is the newer.
                        self.held = false;
                        Side::Memory
                    }
                },
            };
            self.row = Some(side);
            if side == Side::Files {
                if self.trail.is_on() {
                    self.row_after_dead();
                }
                return Ok(At::Row);
            }
            self.at += 1;
            let kind = self.chunk.slots[self.at - 1].kind;
            if kind == Kind::Deleted {
                self.passed_in_memory();
            }
            if kind == Kind::Live {
                if self.trail.is_on() {
                    self.row_after_dead();
                }
                return Ok(At::Row);
            }
        }
    }

    // Out of the way of the steps over rows, as these three are of few of them.
    #[inline(never)]
    fn passed_in_files(&mut self, at: At) {
        if let Some(c) = &mut self.cursor
            && let Some((n, from)) = c.take_passed(at, &self.trail)
        {
            let since = self.rest.as_ref().map_or(from, |r| &r.start);
            self.trail.pass(n, from, Bound::Included(since));
        }
    }

    #[inline(never)]
    fn passed_in_memory(&mut self) {
        if let Some(k) = self.chunk.key(self.at - 1) {
            let since = self.rest.as_ref().map_or(k, |r| &r.start);
            self.trail.pass(1, k, Bound::Included(since));
        }
    }

    #[inline(never)]
    fn row_after_dead(&mut self) {
        let k = match (self.row, &self.cursor) {
            (Some(Side::Files), Some(c)) => c.settled(),
            _ => self.chunk.key(self.at - 1),
        };
        if let Some(k) = k {
            self.gone = self.trail.row(k);
        }
    }

    /// After a row of the files: gives `row` those that follow it, as [`Cursor::run`] does, up to
    /// the next of memory's.
    #[inline]
    pub fn run(&mut self, row: impl FnMut(Key<'_>, &Bytes, Range<usize>) -> bool) -> Result<()> {
        let until = self.chunk.key(self.at);
        if self.row != Some(Side::Files) || until.is_none() && self.chunk.cut {
            return Ok(());
        }
        match &mut self.cursor {
            Some(c) => c.run(until, row),
            None => Ok(()),
        }
    }

    /// The row it is on, if it is one of the files, as [`Cursor::lent`] gives it.
    #[inline]
    pub fn lent(&self) -> Option<(&[u8], &Bytes, Range<usize>)> {
        let files = self.cursor.as_ref();
        files
            .filter(|_| self.row == Some(Side::Files))
            .map(Cursor::lent)
    }

    fn end_chunk(&mut self) {
        let last = self.chunk.cut.then(|| self.chunk.slots.len() - 1);
        let next = match (last.and_then(|i| self.chunk.key(i)), &self.chunk.gone) {
            (Some(k), _) => Some([k, &[0]].concat()),
            (None, Some(gone)) => {
                self.trail.around(&gone.start);
                gone.end.clone()
            }
            (None, None) => None,
        };
        let end = self.rest.as_ref().and_then(|r| r.end.clone());
        match next {
            Some(k) => self.go_on(k),
            None => self.rest = None,
        }
        if let Some(end) = end.filter(|_| self.rest.is_none()) {
            self.gone = self.trail.row(&end);
        }
        // The rows are done with: a second end does not move the range again.
        self.chunk.clear();
        self.at = 0;
    }

    /// The next chunk starts at `key`.
    fn go_on(&mut self, key: Vec<u8>) {
        if let Some(rest) = &mut self.rest {
            rest.start = key;
            if rest.is_empty() {
                self.rest = None;
            }
        }
    }

    /// Where the scan found no row though it passed many entries, once after a step that came to a row or to
    /// the chunk's end. It holds at the scan's snapshot, own writes counted.
    #[inline]
    pub fn take_gone(&mut self) -> Option<Passed> {
        self.gone.take()
    }

    /// Between two rows: gives back the blocks held ([`Cursor::pause`]). The row it is on is lent no
    /// more.
    pub fn pause(&mut self) {
        if self.row.take() == Some(Side::Files) {
            self.held = false;
        }
        if let Some(c) = &mut self.cursor {
            c.pause();
        }
    }

    /// Fetches the blocks [`At::Fill`] asked for.
    pub async fn fill(&mut self) -> Result<()> {
        match &mut self.cursor {
            Some(c) => c.fill().await,
            None => Ok(()),
        }
    }

    /// After a failed [`MergeScan::fill`]: drops the chunk and the files, so that the next chunk
    /// goes on after the last row returned, with a view taken anew.
    pub fn retake(&mut self) {
        // The files' side may be ahead of the memory's, over deleted keys: then the next memory
        // row, or the end of what memory was taken for, is where to go on.
        let after = |k: &[u8]| [k, &[0]].concat();
        // A row held, of a scan paused before it was given, is still to come.
        let given = !self.held || self.row == Some(Side::Files);
        let file = self.cursor.as_ref().and_then(Cursor::settled);
        let file = file.map(|k| if given { after(k) } else { k.to_vec() });
        let past = self.at.checked_sub(1).and_then(|i| self.chunk.key(i));
        let done = past.map(after).max(file);
        let known = match self.chunk.key(self.at) {
            Some(k) => Some(k.to_vec()),
            None if self.chunk.cut => past.map(after),
            None => None,
        };
        let from = match (done, known) {
            (Some(d), Some(k)) => Some(d.min(k)),
            (d, _) => d,
        };
        // Of a scan paused since, both sides may be behind where the chunk began.
        let ahead = |k: &Vec<u8>| self.rest.as_ref().is_some_and(|r| *k > r.start);
        if let Some(from) = from.filter(ahead) {
            self.go_on(from);
        }
        self.cursor = None;
        self.chunk.clear();
        (self.at, self.held, self.dry, self.row) = (0, false, false, None);
    }

    /// The key and value of the row the last [`MergeScan::advance`] stopped on.
    ///
    /// # Panics
    ///
    /// If it did not stop on a row.
    pub fn row(&self) -> (&[u8], &[u8]) {
        match self.row.expect("on a row") {
            Side::Files => self.cursor.as_ref().expect("a row of the files").row(),
            Side::Memory => {
                let s = self.chunk.slots[self.at - 1];
                (
                    &self.chunk.buf[s.key..s.value],
                    &self.chunk.buf[s.value..s.end],
                )
            }
        }
    }
}
