//! Rows by their keys, several looked up together.

use pscale_exec::Result;
use pscale_exec::memory::Reservation;
use pscale_store::{Chunk, LOOKUPS};
use pscale_txn::View;

use super::InGroup;

/// The first keys looked up together, unless the reader said how many rows it wants: if it stops
/// early, so many rows were read for nothing.
const FIRST: usize = 8;

/// What the rows looked up together take, about: where rows are long, fewer are asked for.
const BYTES: usize = 1 << 20;

/// Rows looked up together, and how many of them are given.
pub(super) struct Found {
    pub(super) rows: InGroup,
    view: View,
    chunk: Chunk,
    next: usize,
    most: usize,
    /// What the rows take of the statement's memory, in a database spread over groups.
    held: Option<Reservation>,
}

impl Found {
    pub(super) fn new(rows: InGroup, view: View, held: Option<Reservation>) -> Self {
        Found {
            rows,
            view,
            chunk: Chunk::new(),
            next: 0,
            most: FIRST,
            held,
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

    /// How many keys it would look up next.
    pub(super) fn most(&self) -> usize {
        self.most
    }

    /// The reader will likely stop after `rows` rows.
    pub(super) fn expect(&mut self, rows: usize) {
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
        let mut few = [&[][..]; LOOKUPS];
        let count = keys.len().min(self.most);
        for (to, key) in few.iter_mut().zip(keys.take(count)) {
            *to = key;
        }
        self.next = 0;
        let looked = (self.rows).read_many(self.view, &few[..count], &mut self.chunk)?;
        let bytes = self.chunk.held();
        if let Some(held) = &mut self.held {
            held.resize(bytes)?;
        }
        let room = BYTES / (bytes / looked.max(1)).max(1);
        self.most = (looked * 4).min(room).clamp(1, LOOKUPS);
        Ok((looked, self.chunk.len()))
    }

    /// Holds no page of the cache until the next row is asked for, which may be long.
    pub(super) fn rest(&mut self) {
        self.chunk.pause();
    }
}
