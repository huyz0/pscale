//! A range scan over memory and files.
//!
//! It goes chunk by chunk. For each, the engine copies the memory part (what the transaction
//! sees there, its own writes included, deletes too) into the scan's [`Chunk`] and hands over
//! the bucket's view, in one step; the scan then merges the two outside the engine. Memory and
//! files are taken together each time (decision OQ-58), so a long scan pins neither, and a fold
//! that moves rows from one to the other between chunks loses none.

use std::cmp::Ordering;
use std::ops::Range;
use std::sync::Arc;

use bytes::Bytes;
use pscale_clock::Timestamp;
use pscale_sst::block::Slack;
use pscale_sst::entry::cmp_key;
use pscale_sst::{KeyRange, Result};

use crate::cursor::{At, Cursor};
use crate::view::View;

/// Rows a chunk's memory part holds at most, unless its caller stops it earlier.
pub const CHUNK_ROWS: usize = 2048;
/// Bytes a chunk's memory part may reach before it is cut.
pub const CHUNK_BYTES: usize = 64 * 1024;
/// Keys without a visible version a chunk's memory part may pass before it is cut: its caller
/// holds the engine while it looks.
pub const CHUNK_PASSED: usize = 16 * 1024;

/// What memory says of a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Live,
    Deleted,
    /// Nothing the snapshot sees: the files may have a version it does.
    Unseen,
}

#[derive(Clone, Copy, Debug)]
struct Slot {
    key: usize,
    value: usize,
    end: usize,
    kind: Kind,
}

/// The memory part of one step of a scan: rows and deletes in key order, in one buffer that is
/// kept from chunk to chunk.
#[derive(Debug)]
pub struct Chunk {
    buf: Vec<u8>,
    slots: Vec<Slot>,
    cut: bool,
    /// Rows it holds at most.
    rows: usize,
    /// Keys passed.
    passed: usize,
}

impl Default for Chunk {
    fn default() -> Self {
        Self {
            buf: Vec::new(),
            slots: Vec::new(),
            cut: false,
            rows: CHUNK_ROWS,
            passed: 0,
        }
    }
}

impl Chunk {
    /// Adds `key` with its visible version, a delete for none. False once the chunk is full:
    /// this row is its last, and the caller stops here.
    #[must_use = "a full chunk takes no more"]
    pub fn push(&mut self, key: &[u8], value: Option<&[u8]>) -> bool {
        let kind = match value {
            Some(_) => Kind::Live,
            None => Kind::Deleted,
        };
        self.add(key, value.unwrap_or(&[]), kind);
        self.cut = self.slots.len() >= self.rows || self.buf.len() >= CHUNK_BYTES;
        !self.cut
    }

    /// Passes `key`, of whose versions in memory the snapshot sees none. False once that makes
    /// the chunk full, as for [`Chunk::push`].
    #[must_use = "a full chunk takes no more"]
    pub fn pass(&mut self, key: &[u8]) -> bool {
        self.passed += 1;
        if self.passed == CHUNK_PASSED {
            self.add(key, &[], Kind::Unseen);
            self.cut = true;
        }
        !self.cut
    }

    fn add(&mut self, key: &[u8], value: &[u8], kind: Kind) {
        debug_assert!(!self.cut, "a cut chunk takes no more");
        let at = self.buf.len();
        self.buf.extend_from_slice(key);
        let mid = self.buf.len();
        self.buf.extend_from_slice(value);
        self.slots.push(Slot {
            key: at,
            value: mid,
            end: self.buf.len(),
            kind,
        });
    }

    /// Whether it was full before the caller had pushed all.
    pub fn is_cut(&self) -> bool {
        self.cut
    }

    /// Its `i`th key with the row the snapshot sees, none for a delete; none after the last.
    #[inline]
    pub(crate) fn seen(&self, i: usize) -> Option<(&[u8], Option<&[u8]>)> {
        let s = self.slots.get(i).filter(|s| s.kind != Kind::Unseen)?;
        let live = s.kind == Kind::Live;
        let value = live.then(|| &self.buf[s.value..s.end]);
        Some((&self.buf[s.key..s.value], value))
    }

    fn key(&self, i: usize) -> Option<&[u8]> {
        self.slots.get(i).map(|s| &self.buf[s.key..s.value])
    }

    fn clear(&mut self) {
        self.buf.clear();
        self.slots.clear();
        self.cut = false;
        self.passed = 0;
    }
}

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
        let same = match (&self.cursor, &view) {
            (Some(c), Some(v)) => Arc::ptr_eq(c.view(), v),
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.cursor = view.map(|v| {
                let c = Cursor::new(v, rest.clone(), self.ts);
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
                match c.advance()? {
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
                return Ok(At::Row);
            }
            self.at += 1;
            if self.chunk.slots[self.at - 1].kind == Kind::Live {
                return Ok(At::Row);
            }
        }
    }

    /// After a row of the files: gives `row` those that follow it, as [`Cursor::run`] does, up to
    /// the next of memory's.
    #[inline]
    pub fn run(&mut self, row: impl FnMut(Slack<'_>, &Bytes, Range<usize>) -> bool) -> Result<()> {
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
        match last.and_then(|i| self.chunk.key(i)) {
            Some(k) => self.go_on([k, &[0]].concat()),
            None => self.rest = None,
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
