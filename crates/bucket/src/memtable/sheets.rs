//! The sheets of a memtable: rows that came in one piece and stay in it.
//!
//! A sheet is taken only where the memtable had no key, so a version that its tree has of the same key
//! is always a newer one. Until the tree gets a key between those of a sheet, nobody asks the tree for one. Sheets do not overlap: they are found by their last keys.

use std::ops::Bound;
use std::sync::Arc;

use pscale_clock::Timestamp;

use super::tree::{Range, Tree};
use super::{ApplyError, KEYS_PER_MARK, Memtable, VERSION_OVERHEAD, VersionRef, is_empty_range};
use crate::sheet::{SHEET_ROWS, Sheet};

/// One sheet and when it was committed.
#[derive(Debug)]
pub(super) struct Held {
    pub(super) ts: Timestamp,
    pub(super) sheet: Arc<Sheet>,
    /// The tree has keys between its first and its last one.
    is_mixed: bool,
}

impl Held {
    /// The tree has nothing of `key`, which is not behind the last one here.
    #[inline]
    fn is_alone(&self, key: &[u8]) -> bool {
        !self.is_mixed && *key >= *self.sheet.first()
    }

    fn version(&self, i: usize) -> VersionRef<'_> {
        VersionRef {
            ts: self.ts,
            value: Some(self.sheet.row(i).1),
        }
    }
}

/// All of them.
#[derive(Debug, Default)]
pub(super) struct Sheets {
    by_last: Tree<Held>,
    rows: usize,
}

impl Sheets {
    #[inline]
    pub(super) fn is_empty(&self) -> bool {
        self.rows == 0
    }

    pub(super) fn rows(&self) -> usize {
        self.rows
    }

    /// The first sheet that does not end below `key`.
    #[inline]
    fn at(&self, key: &[u8]) -> Option<&Held> {
        self.by_last.first_from(key).map(|(_, held)| held)
    }

    /// The version that a sheet has of `key`.
    #[inline]
    pub(super) fn get(&self, key: &[u8]) -> Option<VersionRef<'_>> {
        if self.is_empty() {
            return None;
        }
        let held = self.at(key)?;
        Some(held.version(held.sheet.search(key).ok()?))
    }

    /// What a sheet has of `key`, if the tree has nothing of it for certain.
    #[inline]
    pub(super) fn alone(&self, key: &[u8]) -> Option<Option<VersionRef<'_>>> {
        if self.is_empty() {
            return None;
        }
        let held = self.at(key).filter(|held| held.is_alone(key))?;
        Some(held.sheet.search(key).ok().map(|i| held.version(i)))
    }

    /// Notes that the tree gets `key`.
    #[inline]
    pub(super) fn mix(&mut self, key: &[u8]) {
        if self.is_empty() {
            return;
        }
        let place = self.by_last.place_from(key);
        if let Some((_, held)) = self.by_last.at_mut(place)
            && *key >= *held.sheet.first()
        {
            held.is_mixed = true;
        }
    }

    /// The rows in a range that is not empty.
    pub(super) fn range(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> Rows<'_> {
        if self.is_empty() || is_empty_range(start, end) {
            return Rows::none(self);
        }
        let from = match start {
            Bound::Unbounded => Bound::Unbounded,
            Bound::Included(k) | Bound::Excluded(k) => Bound::Included(k),
        };
        let left = self.by_last.range(from, Bound::Unbounded);
        let end = match end {
            Bound::Unbounded => None,
            // Most ranges end where they start.
            Bound::Included(k) | Bound::Excluded(k) => match left.beside().first() {
                Some((last, held)) if *k <= **last => Some(held),
                _ => self.at(k),
            },
        }
        .map(|held| (held, held.sheet.within(Bound::Unbounded, end).1));
        let mut rows = Rows {
            left,
            end,
            held: None,
            at: 0,
            to: 0,
        };
        if rows.enter() {
            // Only the first one may begin before the range.
            if let Some(held) = rows.held {
                rows.at = held.sheet.within(start, Bound::Unbounded).0.min(rows.to);
            }
        }
        rows
    }

    /// The key with `n` keys of the range from it on, one at least; none if it has fewer.
    pub(super) fn nth_back(
        &self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        n: usize,
    ) -> Option<&[u8]> {
        if self.is_empty() || is_empty_range(start, end) {
            return None;
        }
        let mut n = n.max(1);
        let mut place = match end {
            Bound::Unbounded => self.by_last.end(),
            Bound::Included(k) | Bound::Excluded(k) => self.by_last.place_from(k),
        };
        // The sheet that the range ends in, or else none and then the one before it.
        if let Some(held) = self.by_last.at(place) {
            let (from, to) = held.sheet.within(start, end);
            if to - from >= n {
                return Some(held.sheet.row(to - n).0);
            }
            n -= to - from;
        }
        loop {
            place = self.by_last.before(place)?;
            let sheet = &self.by_last.at(place)?.sheet;
            let from = sheet.within(start, Bound::Unbounded).0;
            if sheet.len() - from >= n {
                return Some(sheet.row(sheet.len() - n).0);
            }
            if from > 0 {
                return None;
            }
            n -= sheet.len();
        }
    }
}

/// Rows of sheets, in order.
#[derive(Clone, Debug)]
pub(super) struct Rows<'a> {
    left: Range<'a, Held>,
    /// The sheet where the range ends, and before which of its rows.
    end: Option<(&'a Held, usize)>,
    pub(super) held: Option<&'a Held>,
    /// The next row of that, and where those of the range end.
    pub(super) at: usize,
    pub(super) to: usize,
}

impl<'a> Rows<'a> {
    fn none(of: &'a Sheets) -> Self {
        Rows {
            left: of.by_last.none(),
            end: None,
            held: None,
            at: 0,
            to: 0,
        }
    }

    /// Whether the tree has no key of the range for certain, which starts at `start`, before any row is taken.
    pub(super) fn is_all(&self, start: Bound<&[u8]>) -> bool {
        let (Some(held), Some((last, _))) = (self.held, self.end) else {
            return false;
        };
        let (Bound::Included(key) | Bound::Excluded(key)) = start else {
            return false;
        };
        std::ptr::eq(held, last) && held.is_alone(key)
    }

    /// Goes to the next sheet with a row of the range; false if there is none.
    pub(super) fn enter(&mut self) -> bool {
        let next = self.left.next();
        let Some((_, held)) = next else {
            self.held = None;
            return false;
        };
        (self.at, self.to) = (0, held.sheet.len());
        if let Some((last, to)) = self.end
            && std::ptr::eq(last, held)
        {
            self.to = to;
            self.left = self.left.ended();
        }
        self.held = (self.to > 0).then_some(held);
        self.held.is_some()
    }

    /// Whether there is a row left, which is then at hand.
    #[inline]
    pub(super) fn has_row(&mut self) -> bool {
        self.held.is_some() && (self.at < self.to || self.enter())
    }

    /// The row at hand, and goes on.
    #[inline]
    pub(super) fn take(&mut self, held: &'a Held) -> (&'a [u8], VersionRef<'a>) {
        let (key, value) = held.sheet.row(self.at);
        self.at += 1;
        let ts = held.ts;
        let value = Some(value);
        (key, VersionRef { ts, value })
    }

    /// Each sheet with the rows of the range that it has: from which up to which.
    fn parts(mut self) -> impl Iterator<Item = (&'a Held, usize, usize)> {
        std::iter::from_fn(move || {
            let found = self.has_row().then_some((self.held?, self.at, self.to))?;
            self.at = self.to;
            Some(found)
        })
    }

    /// Whether one was committed after `ts`.
    pub(super) fn any_after(self, ts: Timestamp) -> bool {
        self.parts().any(|(held, ..)| held.ts > ts)
    }
}

impl Memtable {
    /// Adds the rows of one commit that came in one piece. It keeps the piece if that has many and
    /// there is no key in between yet; else each row goes in by itself.
    pub fn apply_sheet(&mut self, ts: Timestamp, sheet: &Arc<Sheet>) -> Result<(), ApplyError> {
        if ts == Timestamp::MAX {
            return Err(ApplyError::ReservedTimestamp);
        }
        let (first, last) = (sheet.first(), sheet.last());
        let within = (Bound::Included(first), Bound::Included(last));
        let is_free = self.range(within.0, within.1).next().is_none()
            && (self.sheets.at(first)).is_none_or(|held| last < held.sheet.first());
        if sheet.len() < SHEET_ROWS || !is_free {
            let mut rows = sheet.rows(0, sheet.len());
            return rows.try_for_each(|(key, value)| self.apply(key, ts, Some(value)));
        }
        let mut size = sheet.size() + VERSION_OVERHEAD + last.len();
        if self.recent.as_ref().is_some_and(|r| r.is_on()) {
            for (key, _) in sheet.rows(0, sheet.len()) {
                size += self.note_recent(key, ts);
            }
        }
        // Marks lie as far apart as if each key had come alone.
        let keys = self.keys.len() + self.sheets.rows();
        let to_mark = KEYS_PER_MARK - 1 - keys % KEYS_PER_MARK;
        for i in (to_mark..sheet.len()).step_by(KEYS_PER_MARK) {
            let key = sheet.row(i).0;
            size += VERSION_OVERHEAD + key.len();
            self.marks.insert(Box::from(key));
        }
        self.sheets.rows += sheet.len();
        let held = Held {
            ts,
            sheet: Arc::clone(sheet),
            is_mixed: false,
        };
        if let Err(place) = self.sheets.by_last.find(last) {
            self.sheets.by_last.insert(place, Box::from(last), held);
        }
        self.count(ts, sheet.len(), size);
        Ok(())
    }
}

mod many;
#[cfg(test)]
mod tests;
