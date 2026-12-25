//! Several keys to look up: in order, each once.

use pscale_catalog::covered::Covered;
use pscale_catalog::entry::row_of_entry;
use pscale_catalog::key;
use pscale_exec::memory::Reservation;
use pscale_exec::ops::RowCursor;
use pscale_exec::plan::{IndexRef, TableRef};
use pscale_exec::types::Datum;
use pscale_exec::{ExecError, Result, SqlState};

use super::beside::Beside;
use super::chunks::Chunks;
use super::found::Found;
use super::only::Only;
use super::{Cursor, corrupt};

/// The bytes of rows made together, about: they stay in the processor's cache.
const BYTES: usize = 64 << 10;

/// Keys, or beginnings of keys, in order and each once.
pub(super) struct Keys {
    bytes: Vec<u8>,
    /// Where each begins and ends.
    at: Vec<(u32, u32)>,
    pub(super) next: usize,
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
        Ok(Keys::within(bytes, at))
    }

    /// These themselves, each once.
    pub(super) fn whole<'k>(keys: impl Iterator<Item = &'k [u8]>) -> Result<Keys> {
        let (mut bytes, mut at) = (Vec::new(), Vec::new());
        for key in keys {
            let end = |n| u32::try_from(n).map_err(|_| too_many());
            let from = end(bytes.len())?;
            bytes.extend_from_slice(key);
            at.push((from, end(bytes.len())?));
        }
        Ok(Keys::within(bytes, at))
    }

    /// Those in `bytes`, each from one place to another.
    pub(super) fn within(bytes: Vec<u8>, mut at: Vec<(u32, u32)>) -> Keys {
        let of = |(from, to): (u32, u32)| &bytes[from as usize..to as usize];
        at.sort_unstable_by(|a, b| of(*a).cmp(of(*b)));
        at.dedup_by(|a, b| of(*a) == of(*b));
        Keys { at, next: 0, bytes }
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

    /// How many of all it has given.
    pub(super) fn given(&self) -> (usize, usize) {
        (self.next, self.at.len())
    }

    /// Those that [`Keys::next`] would give.
    pub(super) fn left(&self) -> impl ExactSizeIterator<Item = &[u8]> + DoubleEndedIterator {
        let left = self.at[self.next.min(self.at.len())..].iter();
        left.map(|(from, to)| &self.bytes[*from as usize..*to as usize])
    }
}

fn too_many() -> ExecError {
    ExecError::new(SqlState::ProgramLimitExceeded, "too many keys to look up")
}

/// The rows of whole primary keys.
pub(super) struct Gets {
    pub(super) keys: Keys,
    pub(super) found: Found,
    /// What the keys take, where they may be many.
    _held: Option<Reservation>,
    /// Whether the rows may be made of the keys, and how.
    sure: bool,
    only: Option<Covered>,
    /// The rows made last.
    made: Vec<u8>,
    ends: Vec<usize>,
}

impl Gets {
    pub(super) fn new(keys: Keys, found: Found) -> Self {
        Gets {
            keys,
            found,
            _held: None,
            sure: false,
            only: None,
            made: Vec::new(),
            ends: Vec::new(),
        }
    }

    /// That every key has a row that the reader wants, unless told otherwise.
    pub(super) fn sure(mut self, sure: bool) -> Self {
        self.sure = sure;
        self
    }

    /// Makes the rows of the next keys, at most `max`.
    fn make(&mut self, max: usize) -> Result<()> {
        self.made.clear();
        self.ends.clear();
        let Some(only) = &mut self.only else {
            return Ok(());
        };
        while self.ends.len() < max && self.made.len() < BYTES {
            let Some(key) = self.keys.next() else {
                break;
            };
            only.push(key, &[], &mut self.made)?;
            self.ends.push(self.made.len());
        }
        Ok(())
    }

    /// Whose keys are in `held`.
    pub(super) fn holding(mut self, held: Reservation) -> Self {
        self._held = Some(held);
        self
    }
}

impl RowCursor for Gets {
    fn knows(&mut self, table: &TableRef, wanted: &[bool]) -> bool {
        if self.sure {
            let key = IndexRef {
                id: 0,
                name: String::new(),
                columns: table.primary_key.clone(),
                unique: true,
            };
            self.only = Covered::of(table, &key, wanted);
        }
        self.only.is_some()
    }

    fn lends(&self) -> bool {
        self.only.is_some()
    }

    fn rows<'a>(&'a mut self, max: usize, rows: &mut Vec<&'a [u8]>) -> Result<()> {
        if self.only.is_none() {
            if max > 0 {
                rows.extend(self.next_row()?);
            }
            return Ok(());
        }
        if self.only.as_ref().is_some_and(|o| o.same().is_some()) {
            let count = max.min(self.keys.left().len());
            self.keys.next += count;
            let row = self.only.as_ref().and_then(Covered::same);
            rows.extend(std::iter::repeat_n(row.unwrap_or_default(), count));
            return Ok(());
        }
        self.make(max)?;
        let mut from = 0;
        rows.extend(self.ends.iter().map(|&to| {
            let row = &self.made[from..to];
            from = to;
            row
        }));
        Ok(())
    }

    fn next_row(&mut self) -> Result<Option<&[u8]>> {
        if self.only.is_some() {
            self.make(1)?;
            return Ok(self.ends.first().map(|&end| &self.made[..end]));
        }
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

    fn is_broad(&mut self) -> Result<bool> {
        self.finds_many()
    }

    fn turn(&mut self) -> Result<()> {
        self.keys.turn();
        Ok(())
    }

    fn expect(&mut self, rows: usize) {
        self.found.expect(rows);
    }
}

/// The most entries taken before their rows are read, and about the bytes of those rows' keys.
const RUN: usize = 2_048;
const RUN_BYTES: usize = 64 << 10;
/// About the bytes of keys taken to learn whether there are more rows than some.
const AHEAD_BYTES: usize = 256 << 10;

/// The rows that a range of index entries stands for.
pub(super) struct Indexed {
    pub(super) entries: Chunks,
    /// What number the rows are stored under.
    heap: u32,
    /// The keys of the rows that the next entries stand for, and where each ends.
    pub(super) keys: Vec<u8>,
    pub(super) ends: Vec<usize>,
    /// How many entries are taken first.
    first: usize,
    /// How many of the keys were looked up or scanned.
    looked: usize,
    /// The keys up to here are looked up.
    alone: usize,
    /// The last of them.
    pub(super) one: Vec<u8>,
    found: Found,
    /// Those after them are scanned.
    pub(super) beside: Beside,
    /// None of them is: the entries hold all that is read of the rows.
    only: Only,
    /// Whether that may be so.
    coverable: bool,
}

/// Key `i` of those that end at `ends`.
pub(super) fn key_at<'k>(keys: &'k [u8], ends: &[usize], i: usize) -> &'k [u8] {
    &keys[i.checked_sub(1).map_or(0, |i| ends[i])..ends[i]]
}

/// Where the rows that come next are.
enum Next {
    Found(usize),
    Beside(usize),
}

impl Indexed {
    pub(super) fn new(entries: Chunks, heap: u32, held: Reservation) -> Self {
        let found = Found::known(entries.rows.clone(), entries.view, held);
        Indexed {
            first: found.most(),
            beside: Beside::new(&entries),
            entries,
            heap,
            keys: Vec::new(),
            ends: Vec::new(),
            looked: 0,
            alone: 0,
            one: Vec::new(),
            found,
            only: Only::default(),
            coverable: true,
        }
    }

    /// Whether it may answer by its entries alone, which it does unless told so.
    pub(super) fn coverable(mut self, coverable: bool) -> Self {
        self.coverable = coverable;
        self
    }

    /// Takes entries until it holds the keys of `most` rows, or `bytes` of them. False if there are no
    /// more entries.
    pub(super) fn gather(&mut self, most: usize, bytes: usize) -> Result<bool> {
        while self.ends.len() < most && self.keys.len() < bytes {
            let Some(i) = self.entries.advance()? else {
                return Ok(false);
            };
            let (entry, value) = self.entries.chunk.row(i);
            row_of_entry(&mut self.one, self.heap, entry, value)?;
            if self.ends.is_empty() {
                // The others are about as long.
                self.ends.reserve(most);
                self.keys.reserve(bytes.min(most * self.one.len()));
            }
            self.keys.extend_from_slice(&self.one);
            self.ends.push(self.keys.len());
        }
        Ok(true)
    }

    /// Takes the next entries, more each time; false if there are none.
    fn go_on(&mut self) -> Result<bool> {
        let most = after(self.ends.len(), self.first);
        self.keys.clear();
        self.ends.clear();
        self.looked = 0;
        self.alone = 0;
        self.beside.to = 0;
        self.gather(most, RUN_BYTES)?;
        Ok(!self.ends.is_empty())
    }

    /// Goes on to the next row.
    fn step(&mut self) -> Result<Option<Next>> {
        loop {
            if let Some(i) = self.found.advance() {
                return Ok(Some(Next::Found(i)));
            }
            if self.looked < self.alone {
                let keys = (self.looked..self.alone).map(|i| key_at(&self.keys, &self.ends, i));
                let (looked, rows) = self.found.read(keys)?;
                self.looked += looked;
                if rows < looked {
                    return Err(lost());
                }
            } else if self.looked < self.beside.to {
                let i = self
                    .beside
                    .find(key_at(&self.keys, &self.ends, self.looked))?;
                self.looked += 1;
                return Ok(Some(Next::Beside(i)));
            } else if self.looked < self.ends.len() || self.go_on()? {
                self.alone = self.beside.plan(&self.keys, &self.ends, self.looked)?;
            } else {
                return Ok(None);
            }
        }
    }
}

/// How many entries to take after `taken`.
fn after(taken: usize, first: usize) -> usize {
    match taken {
        0 => first,
        n => (4 * n).min(RUN),
    }
}

pub(super) fn lost() -> ExecError {
    corrupt("an index entry without its row")
}

impl RowCursor for Indexed {
    fn next_row(&mut self) -> Result<Option<&[u8]>> {
        if self.only.covers() {
            return self.only.next(&mut self.entries);
        }
        Ok(match self.step()? {
            Some(Next::Found(i)) => Some(self.found.row(i)),
            Some(Next::Beside(i)) => Some(self.beside.row(i)),
            None => None,
        })
    }

    fn rest(&mut self) {
        self.entries.pause();
        self.found.rest();
        self.beside.rest();
    }

    fn is_broad(&mut self) -> Result<bool> {
        self.finds_many()
    }

    fn has_more(&mut self, rows: usize) -> Result<bool> {
        self.gather(rows + 1, AHEAD_BYTES)?;
        Ok(self.ends.len() > rows)
    }

    fn covers(&mut self, table: &TableRef, index: &IndexRef, wanted: &[bool]) -> bool {
        if self.coverable {
            self.only = Only::new(Covered::of(table, index, wanted));
        }
        self.only.covers()
    }

    /// While rows are scanned: those looked up are few at a time.
    fn lends(&self) -> bool {
        self.only.covers() || self.beside.lends()
    }

    fn rows<'a>(&'a mut self, max: usize, rows: &mut Vec<&'a [u8]>) -> Result<()> {
        if max == 0 {
            return Ok(());
        }
        if self.only.covers() {
            return self.only.lend(&mut self.entries, max, rows);
        }
        match self.step()? {
            Some(Next::Found(i)) => self.found.lend(i, max, rows),
            Some(Next::Beside(i)) => {
                let (keys, ends) = (&self.keys, &self.ends);
                let to = self.beside.to.min(self.looked + max - 1);
                let next = (self.looked..to).map(|i| key_at(keys, ends, i));
                self.looked += self.beside.lend(i, next, rows)?;
            }
            None => {}
        }
        Ok(())
    }

    fn turn(&mut self) -> Result<()> {
        self.entries.turn();
        Ok(())
    }

    fn expect(&mut self, rows: usize) {
        self.entries.expect(rows);
        self.found.expect(rows);
        self.first = rows.clamp(1, RUN);
    }

    fn split(&mut self) -> Result<Vec<Cursor>> {
        let parts = self.entries.split()?;
        Ok(parts
            .into_iter()
            .map(|c| {
                let mut part = Indexed::new(c, self.heap, self.found.another());
                part.only = self.only.another();
                Box::new(part) as Cursor
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::after;

    #[test]
    fn entries_are_taken_more_and_more_at_a_time() {
        let mut given = 0;
        let mut all = Vec::new();
        for _ in 0..6 {
            let next = after(all.last().copied().unwrap_or(0), 8);
            assert!(next <= 8 || next <= 4 * given);
            given += next;
            all.push(next);
        }
        assert_eq!(all, [8, 32, 128, 512, 2_048, 2_048]);
        assert_eq!((after(0, 100), after(100, 100)), (100, 400));
    }
}
