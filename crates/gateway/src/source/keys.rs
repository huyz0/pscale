//! Several keys to look up: in order, each once.

use pscale_catalog::entry::row_of_entry;
use pscale_catalog::key;
use pscale_exec::memory::Reservation;
use pscale_exec::ops::RowCursor;
use pscale_exec::types::Datum;
use pscale_exec::{ExecError, Result, SqlState};

use super::chunks::Chunks;
use super::found::Found;
use super::{Cursor, corrupt};

/// Keys, or beginnings of keys, in order and each once.
pub(super) struct Keys {
    bytes: Vec<u8>,
    /// Where each begins and ends.
    at: Vec<(u32, u32)>,
    next: usize,
}

impl Keys {
    /// Those of `values`, each after `prefix`.
    pub(super) fn new(prefix: &[u8], values: &[Vec<Datum>]) -> Result<Keys> {
        let mut bytes = Vec::with_capacity(values.len() * (prefix.len() + 8));
        let mut at = Vec::with_capacity(values.len());
        let mut one = Vec::new();
        for v in values {
            one.clear();
            one.extend_from_slice(prefix);
            // No row has a key that is too long.
            if key::find(&mut one, v)? {
                let from = bytes.len();
                bytes.extend_from_slice(&one);
                let end = |n| u32::try_from(n).map_err(|_| too_many());
                at.push((end(from)?, end(bytes.len())?));
            }
        }
        let of = |(from, to): (u32, u32)| &bytes[from as usize..to as usize];
        at.sort_unstable_by(|a, b| of(*a).cmp(of(*b)));
        at.dedup_by(|a, b| of(*a) == of(*b));
        Ok(Keys { at, next: 0, bytes })
    }

    /// From the last to the first, from the start.
    pub(super) fn turn(&mut self) {
        self.at.reverse();
        self.next = 0;
    }

    pub(super) fn next(&mut self) -> Option<&[u8]> {
        let (from, to) = *self.at.get(self.next)?;
        self.next += 1;
        Some(&self.bytes[from as usize..to as usize])
    }

    /// Those that [`Keys::next`] would give.
    fn left(&self) -> impl ExactSizeIterator<Item = &[u8]> {
        let left = self.at[self.next.min(self.at.len())..].iter();
        left.map(|(from, to)| &self.bytes[*from as usize..*to as usize])
    }
}

fn too_many() -> ExecError {
    ExecError::new(SqlState::ProgramLimitExceeded, "too many keys to look up")
}

/// The rows of whole primary keys.
pub(super) struct Gets {
    keys: Keys,
    found: Found,
}

impl Gets {
    pub(super) fn new(keys: Keys, found: Found) -> Self {
        Gets { keys, found }
    }
}

impl RowCursor for Gets {
    fn next_row(&mut self) -> Result<Option<&[u8]>> {
        loop {
            if let Some(i) = self.found.advance() {
                return Ok(Some(self.found.row(i)));
            }
            let left = self.keys.left();
            if left.len() == 0 {
                return Ok(None);
            }
            let (looked, _) = self.found.read(left)?;
            self.keys.next += looked;
        }
    }

    fn rest(&mut self) {
        self.found.rest();
    }

    fn turn(&mut self) -> Result<()> {
        self.keys.turn();
        Ok(())
    }

    fn expect(&mut self, rows: usize) {
        self.found.expect(rows);
    }
}

/// The rows that a range of index entries stands for.
pub(super) struct Indexed {
    entries: Chunks,
    /// The keys of the rows that the next entries stand for, and where each ends.
    keys: Vec<u8>,
    ends: Vec<usize>,
    /// How many of them were looked up.
    looked: usize,
    one: Vec<u8>,
    found: Found,
}

impl Indexed {
    pub(super) fn new(entries: Chunks, held: Reservation) -> Self {
        let found = Found::new(entries.rows.clone(), entries.view, held);
        Indexed {
            entries,
            keys: Vec::new(),
            ends: Vec::new(),
            looked: 0,
            one: Vec::new(),
            found,
        }
    }

    /// Takes the next entries, as many as rows are looked up together.
    fn gather(&mut self) -> Result<()> {
        self.keys.clear();
        self.ends.clear();
        self.looked = 0;
        while self.ends.len() < self.found.most()
            && let Some(i) = self.entries.advance()?
        {
            let (entry, value) = self.entries.chunk.row(i);
            row_of_entry(&mut self.one, entry, value)?;
            self.keys.extend_from_slice(&self.one);
            self.ends.push(self.keys.len());
        }
        Ok(())
    }
}

impl RowCursor for Indexed {
    fn next_row(&mut self) -> Result<Option<&[u8]>> {
        if let Some(i) = self.found.advance() {
            return Ok(Some(self.found.row(i)));
        }
        if self.looked == self.ends.len() {
            self.gather()?;
            if self.ends.is_empty() {
                return Ok(None);
            }
        }
        let (keys, ends) = (&self.keys, &self.ends);
        let key = |i: usize| &keys[i.checked_sub(1).map_or(0, |i| ends[i])..ends[i]];
        let (looked, rows) = self.found.read((self.looked..ends.len()).map(key))?;
        self.looked += looked;
        if rows < looked {
            return Err(corrupt("an index entry without its row"));
        }
        Ok(self.found.advance().map(|i| self.found.row(i)))
    }

    fn rest(&mut self) {
        self.entries.pause();
        self.found.rest();
    }

    fn turn(&mut self) -> Result<()> {
        self.entries.turn();
        Ok(())
    }

    fn expect(&mut self, rows: usize) {
        self.entries.expect(rows);
        self.found.expect(rows);
    }

    fn split(&mut self) -> Result<Vec<Cursor>> {
        let parts = self.entries.split()?;
        Ok(parts
            .into_iter()
            .map(|c| Box::new(Indexed::new(c, self.found.another())) as Cursor)
            .collect())
    }
}
