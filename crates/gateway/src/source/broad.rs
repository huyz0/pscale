//! Whether a scan by an index finds so many rows that reading the whole table costs less.

use std::ops::Bound;

use pscale_catalog::key;
use pscale_exec::Result;
use pscale_store::Weight;

use super::beside::is_stretch;
use super::keys::{Gets, Indexed, key_at};
use super::{InGroup, slice};

/// A scan of fewer rows is not worth a question. On another node each question is a message.
const FEW: usize = 64;
const FEW_AFAR: usize = 512;

/// The most index entries looked at before the first row, and the bytes of their rows' keys.
const LOOK: usize = 2048;
const LOOK_BYTES: usize = 64 << 10;

/// To find a row by its key costs as much CPU time as to pass so many in a scan, about.
const SCANNED: usize = 12;

/// Rows that lie in less than one part in so many of their table cost less by their keys, however
/// many they are: they share blocks, and only those are read.
const SPREAD: usize = 4;

/// What is known of a scan by an index before its first row, in rows.
#[derive(Clone, Copy, Debug)]
struct Scan {
    table: usize,
    /// It finds so many, about.
    rows: usize,
    /// The first of them, and how many rows of the table lie where they do.
    first: usize,
    among: usize,
}

impl Scan {
    fn is_broad(self) -> bool {
        let spread = self.rows as u128 * self.among.max(self.first) as u128;
        self.rows >= self.table / SCANNED
            && spread * SPREAD as u128 >= self.table as u128 * self.first as u128
    }
}

impl InGroup {
    fn few(&self) -> usize {
        match self.group {
            None => FEW,
            Some(_) => FEW_AFAR,
        }
    }

    /// The table that `key` is of, about: the transaction's own writes count as its rows, so that
    /// it is never taken for a small one.
    fn table(&self, key: &[u8]) -> Result<Option<usize>> {
        let all = key.get(..key::PREFIX).map(key::all);
        let weight = all.map_or(Ok(None), |(lo, hi)| self.weigh(slice(&lo), slice(&hi)))?;
        Ok(weight.map(|w: Weight| w.keys + w.own))
    }

    /// How many rows lie from `first` to `last`, about, the transaction's own among them.
    pub(super) fn among(&self, first: &[u8], last: &[u8]) -> Result<Option<usize>> {
        let weight = self.weigh(Bound::Included(first), Bound::Included(last))?;
        Ok(weight.map(|w| w.keys + w.own))
    }
}

impl Gets {
    pub(super) fn finds_many(&self) -> Result<bool> {
        let (mut keys, rows) = (self.keys.left(), &self.found.rows);
        let n = keys.len();
        let (Some(first), Some(last)) = (keys.next(), self.keys.left().next_back()) else {
            return Ok(false);
        };
        if n < rows.few() {
            return Ok(false);
        }
        let Some(table) = rows.table(first)?.filter(|t| n >= t / SCANNED) else {
            return Ok(false);
        };
        // They are in order, all of them.
        let among = rows.among(first, last)?;
        Ok(among.is_some_and(|among| {
            let (rows, first) = (n, n);
            Scan {
                table,
                rows,
                first,
                among,
            }
            .is_broad()
        }))
    }
}

impl Indexed {
    pub(super) fn finds_many(&mut self) -> Result<bool> {
        let rows = self.entries.rows.clone();
        let few = rows.few();
        if self.entries.is_backward() || !self.gather(few, LOOK_BYTES)? {
            return Ok(false);
        }
        let Some(table) = rows.table(&self.one)? else {
            return Ok(false);
        };
        let enough = (table / SCANNED).clamp(few, LOOK);
        if !self.gather(enough, LOOK_BYTES)? {
            return Ok(false);
        }
        let first = self.ends.len();
        let Some(found) = self.entries.weigh(first)?.map(|n| n.max(first)) else {
            return Ok(false);
        };
        let keys = (0..first).map(|i| key_at(&self.keys, &self.ends, i));
        let (low, high) = keys.fold((&self.one[..], &self.one[..]), |(low, high), k| {
            (low.min(k), high.max(k))
        });
        let among = rows.among(low, high)?;
        if is_stretch(&self.keys, &self.ends) {
            self.beside.know(first, among);
        }
        Ok(among.is_some_and(|among| {
            let rows = found;
            Scan {
                table,
                rows,
                first,
                among,
            }
            .is_broad()
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scan_is_broad_by_its_rows_and_by_where_they_lie() {
        let scan = |rows, first, among| {
            let table = 120_000;
            Scan {
                table,
                rows,
                first,
                among,
            }
            .is_broad()
        };
        // One row in 12 of all the table, and fewer.
        assert!(scan(10_000, 1_000, 120_000));
        assert!(!scan(9_999, 1_000, 120_000));
        // A sixth of the table, whose rows lie together, or each beside another.
        assert!(!scan(20_000, 1_000, 1_000));
        assert!(scan(20_000, 1_000, 2_000));
        // Half of it, one after the other; what lies between them is never less than they are.
        assert!(scan(60_000, 1_000, 1_000));
        assert!(scan(60_000, 1_000, 0));
    }
}
