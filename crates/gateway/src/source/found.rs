//! Rows by their keys, several looked up together.

use pscale_exec::Result;
use pscale_exec::memory::Reservation;
use pscale_store::{Chunk, LOOKUPS};
use pscale_txn::View;

use super::InGroup;

/// The first keys looked up together, unless the reader said how many rows it wants: if it stops
/// early, so many rows were read for nothing.
const FIRST: usize = 8;

/// The bytes of the rows looked up together, about: where rows are long, fewer are asked for.
const BYTES: usize = 1 << 20;

/// What a row takes before one is known: a page of the cache.
const PAGE: usize = 32 << 10;

/// Rows looked up together, and how many of them are given.
pub(super) struct Found {
    pub(super) rows: InGroup,
    view: View,
    chunk: Chunk,
    next: usize,
    most: usize,
    /// How many rows the reader still wants before it likely stops, if it said so.
    wanted: usize,
    /// What the rows take of the statement's memory, with the pages they lie in, and what one took
    /// of late, about.
    held: Reservation,
    each: usize,
}

impl Found {
    pub(super) fn new(rows: InGroup, view: View, held: Reservation) -> Self {
        Found {
            rows,
            view,
            chunk: Chunk::new(),
            next: 0,
            most: FIRST,
            wanted: 0,
            held,
            each: PAGE,
        }
    }

    /// The same for keys that an index gives: all have rows.
    pub(super) fn known(rows: InGroup, view: View, held: Reservation) -> Self {
        let chunk = Chunk::known();
        Found {
            chunk,
            ..Found::new(rows, view, held)
        }
    }

    /// The number of the next row not given yet, for [`Found::row`]; `None` once all are.
    pub(super) fn advance(&mut self) -> Option<usize> {
        let i = self.next;
        self.next += usize::from(i < self.chunk.len());
        (i < self.next).then_some(i)
    }

    pub(super) fn row(&self, i: usize) -> &[u8] {
        self.chunk.row(i).1
    }

    /// Adds row `i`, the last one that [`Found::advance`] gave, and those after it, `max` at most.
    pub(super) fn lend<'a>(&'a mut self, i: usize, max: usize, rows: &mut Vec<&'a [u8]>) {
        self.next = self.chunk.len().min(i.saturating_add(max));
        self.chunk.values(i..self.next, rows);
    }

    /// How many keys it would look up next.
    pub(super) fn most(&self) -> usize {
        self.most
    }

    /// The reader will likely stop after `rows` rows.
    pub(super) fn expect(&mut self, rows: usize) {
        self.wanted = rows;
        self.most = rows.clamp(1, LOOKUPS);
    }

    /// Looks up the first of `keys`, in place of the rows it held; answers how many it looked up
    /// and how many of them have a row.
    pub(super) fn read<'k>(
        &mut self,
        keys: impl ExactSizeIterator<Item = &'k [u8]>,
    ) -> Result<(usize, usize)> {
        // Many keys may have no row.
        self.rows.stop.interrupt.check()?;
        let mut count = keys.len().min(self.most);
        // Those held go first.
        self.chunk.restart();
        if self.held.resize(count * self.each).is_err() {
            count = 1;
            self.held.resize(self.each)?;
        }
        let mut few = [&[][..]; LOOKUPS];
        for (to, key) in few.iter_mut().zip(keys.take(count)) {
            *to = key;
        }
        self.next = 0;
        let looked = (self.rows).read_many(self.view, &few[..count], &mut self.chunk)?;
        let held = self.chunk.held();
        self.held.resize(held)?;
        self.each = held / looked.max(1);
        self.wanted = self.wanted.saturating_sub(self.chunk.len());
        self.most = after(looked, self.chunk.bytes(), self.wanted);
        Ok((looked, self.chunk.len()))
    }

    /// One of nothing against the same memory.
    pub(super) fn another(&self) -> Reservation {
        self.held.another()
    }

    /// Holds no page of the cache until the next row is asked for, which may be long.
    pub(super) fn rest(&mut self) {
        self.chunk.pause();
    }
}

/// How many keys to look up after `looked` of them, whose rows are `bytes`: those of the rows still
/// `wanted`, else more and more, and fewer where rows are long.
fn after(looked: usize, bytes: usize, wanted: usize) -> usize {
    let room = BYTES / (bytes / looked.max(1)).max(1);
    let next = if wanted > 0 { wanted } else { looked * 4 };
    next.min(room).clamp(1, LOOKUPS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batches_grow_but_not_for_long_rows() {
        assert_eq!(after(1, 0, 0), 4);
        assert_eq!(after(FIRST, FIRST * 100, 0), 32);
        assert_eq!(after(32, 32 * 100, 0), LOOKUPS);
        assert_eq!(after(LOOKUPS, LOOKUPS * 100, 0), LOOKUPS);
        assert_eq!(after(FIRST, FIRST * 100_000, 0), 10);
        assert_eq!(after(FIRST, FIRST * BYTES, 0), 1);
        assert_eq!(after(1, 9 * BYTES, 0), 1);
        // The second batch for LIMIT 100, and the last that a limit of long rows needs.
        assert_eq!(after(LOOKUPS, LOOKUPS * 100, 36), 36);
        assert_eq!(after(LOOKUPS, LOOKUPS * 100, 900), LOOKUPS);
        assert_eq!(after(FIRST, FIRST * 100_000, 90), 10);
    }
}
