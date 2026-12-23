//! Several keys, or beginnings of keys, each of which may have many rows.

use pscale_catalog::key;
use pscale_exec::Result;
use pscale_store::{Chunk, KeyRange, LOOKUPS};
use pscale_txn::View;

use super::InGroup;
use super::keys::Keys;

/// The first keys read together, unless the reader said how many rows it wants: if it stops early, the
/// others were read for nothing.
const FIRST: usize = 8;

/// A key with more rows than this is one for a scan of its own, and likely the next one is too.
const MANY: usize = 64;

/// So many bytes of rows count as a row more: a key with 32 KiB of them is one for a scan, too.
const WIDE: usize = 512;

/// The keys of a scan that are still to come: read together while each has few rows, else one by one.
pub(super) struct Several {
    keys: Keys,
    /// How many are read together next.
    most: usize,
    /// The rows of the key that is scanned on its own, or was last; none if keys were read together.
    alone: Option<usize>,
    ranges: Vec<KeyRange>,
}

impl Several {
    pub(super) fn new(keys: Keys) -> Self {
        Several {
            keys,
            most: FIRST,
            alone: None,
            ranges: Vec::new(),
        }
    }

    /// From the last to the first, from the start.
    pub(super) fn turn(&mut self) {
        self.keys.turn();
    }

    /// The reader will likely stop after `rows` rows.
    pub(super) fn expect(&mut self, rows: usize) {
        self.most = rows.clamp(1, LOOKUPS);
    }

    /// How many of all keys were read.
    pub(super) fn given(&self) -> (usize, usize) {
        self.keys.given()
    }

    /// Whether the last of them were read together, all their rows at once.
    pub(super) fn is_together(&self) -> bool {
        self.alone.is_none()
    }

    /// Whether the last key had so many rows that the next one is not read with others.
    fn is_for_scans(&self) -> bool {
        self.alone.is_some_and(|n| n > MANY)
    }

    /// The next key, to be scanned on its own.
    pub(super) fn next(&mut self) -> Option<&[u8]> {
        self.alone = Some(0);
        self.keys.next()
    }

    /// The scan of a key on its own gave so many `rows` more, of so many `bytes`.
    pub(super) fn scanned(&mut self, rows: usize, bytes: usize) {
        self.alone = self.alone.map(|n| n + rows.max(bytes / WIDE));
    }

    /// Reads all rows of the next few keys into `chunk`; false if the next is to be scanned on its own,
    /// or there is none.
    pub(super) fn read(&mut self, rows: &InGroup, view: View, chunk: &mut Chunk) -> Result<bool> {
        if self.is_for_scans() {
            return Ok(false);
        }
        let left = self.keys.left();
        let count = left.len().min(self.most);
        if count == 0 {
            return Ok(false);
        }
        self.ranges.resize_with(count, KeyRange::default);
        for (r, k) in self.ranges.iter_mut().zip(left) {
            key::all_into(k, &mut r.start, r.end.get_or_insert_default());
        }
        let read = rows.scan_many(view, &self.ranges, chunk)?;
        self.keys.next += read;
        self.alone = None;
        self.most = after(count, read);
        Ok(read > 0)
    }
}

/// How many keys are read together after `count` of which `read` were answered: those behind them were
/// looked for in vain, and will be again.
fn after(count: usize, read: usize) -> usize {
    let next = if read == count { count * 4 } else { read * 2 };
    next.clamp(1, LOOKUPS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pscale_exec::types::Datum;

    #[test]
    fn batches_grow_while_they_are_answered_whole() {
        assert_eq!([after(8, 8), after(32, 32), after(64, 64)], [32, 64, 64]);
        assert_eq!([after(64, 60), after(64, 2), after(4, 0)], [64, 4, 1]);
    }

    #[test]
    fn a_key_of_many_or_long_rows_keeps_the_next_from_a_batch() {
        let keys = Keys::new(&[0; 16], &[vec![Datum::Int4(1)], vec![Datum::Int4(2)]]).unwrap();
        let mut s = Several::new(keys);
        assert!(!s.is_for_scans());
        assert!(s.next().is_some());
        s.scanned(40, 4_000);
        assert!(!s.is_for_scans());
        s.scanned(40, 4_000);
        assert!(s.is_for_scans());
        // One row of 70 KB.
        assert!(s.next().is_some() && !s.is_for_scans());
        s.scanned(1, 70_000);
        assert!(s.is_for_scans());
    }
}
