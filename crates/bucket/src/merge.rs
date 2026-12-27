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
    /// The chunk before ended where a stretch without rows begins, and the cursor is not behind it yet.
    around: bool,
    trail: Trail,
    /// Dead entries the cursor passed before what it is on, not told to the trail yet, and the key
    /// of one of the first: rows of memory may lie among them.
    ahead: (u64, Vec<u8>),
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
            around: false,
            trail: Trail::default(),
            ahead: (0, Vec::new()),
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
        let stop = self.chunk.ends_before();
        let around = std::mem::take(&mut self.around);
        match (&mut self.cursor, view) {
            // The blocks it holds are read on, stretches or not.
            (Some(c), Some(v)) if Arc::ptr_eq(c.view(), &v) => {
                if self.held && stop.is_some_and(|stop| cmp_key(c.row_key(), stop).is_ge()) {
                    c.give_again();
                    self.held = false;
                }
                c.stop_at(stop);
                if around {
                    c.skip_to(&rest.start);
                }
            }
            (_, view) => {
                self.cursor = view.map(|v| {
                    let mut c = Cursor::new(v, rest.clone(), self.ts);
                    c.stop_at(stop);
                    if self.whole { c.whole() } else { c }
                });
                (self.held, self.ahead.0) = (false, 0);
            }
        }
        // Nothing lies before a stretch that begins here: its blocks are not asked for.
        self.dry = stop.is_some_and(|stop| *stop <= *rest.start);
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
                        self.catch_up(None);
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

    // Out of the way of the steps over rows, as these are of few of them.
    #[inline(never)]
    fn passed_in_files(&mut self, at: At) {
        if let Some(c) = &mut self.cursor
            && let Some((n, from)) = c.take_passed(at, &self.trail)
        {
            if self.ahead.0 == 0 {
                self.ahead.1.clear();
                self.ahead.1.extend_from_slice(from);
            }
            self.ahead.0 += n;
            self.trail.expect();
        }
    }

    /// Tells the trail what the cursor passed: all of it, or what may lie before the `memory`th row of
    /// memory.
    fn catch_up(&mut self, memory: Option<usize>) {
        if self.ahead.0 > 0 {
            self.tell_passed(memory);
        }
    }

    #[inline(never)]
    fn tell_passed(&mut self, memory: Option<usize>) {
        let row = memory.and_then(|i| self.chunk.key(i));
        let (n, from) = (self.ahead.0, &self.ahead.1[..]);
        if row.is_some_and(|k| k <= from) {
            return;
        }
        // Nobody counted on which side of the row they lay.
        let later = if row.is_some() { n / 2 } else { 0 };
        let since = self.rest.as_ref().map_or(from, |r| &r.start);
        self.trail.pass(n - later, from, Bound::Included(since));
        self.ahead.0 = later;
        if let Some(k) = row {
            self.ahead.1.clear();
            self.ahead.1.extend_from_slice(k);
        }
    }

    #[inline(never)]
    fn passed_in_memory(&mut self) {
        self.catch_up(Some(self.at - 1));
        if let Some(k) = self.chunk.key(self.at - 1) {
            let since = self.rest.as_ref().map_or(k, |r| &r.start);
            self.trail.pass(1, k, Bound::Included(since));
        }
    }

    #[inline(never)]
    fn row_after_dead(&mut self) {
        let of_files = self.row == Some(Side::Files);
        self.catch_up((!of_files).then(|| self.at - 1));
        let k = match &self.cursor {
            Some(c) if of_files => c.settled(),
            _ => self.chunk.key(self.at - 1),
        };
        if let Some(k) = k {
            self.gone = self.trail.row(k);
        }
        if self.ahead.0 > 0 {
            self.trail.expect();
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
        if !self.chunk.cut {
            self.catch_up(None);
        }
        let last = self.chunk.cut.then(|| self.chunk.slots.len() - 1);
        let next = match (last.and_then(|i| self.chunk.key(i)), &self.chunk.gone) {
            (Some(k), _) => Some([k, &[0]].concat()),
            (None, Some(gone)) => {
                self.trail.around(&gone.start);
                self.around = true;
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
            None => self.chunk.ends_before().map(<[u8]>::to_vec),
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
        (self.cursor, self.around, self.ahead.0) = (None, false, 0);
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
