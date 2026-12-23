//! Rows that an index finds and that lie side by side in their table: one scan reads them, which costs a
//! sixth of looking up each.

use std::cmp::Ordering;
use std::ops::Bound;

use pscale_exec::Result;

use super::chunks::Chunks;
use super::keys::{key_at, lost};

/// A stretch of fewer keys is looked up: how many rows lie between them is not known so well.
const STRETCH: usize = 256;

/// At most so many times the rows it finds may a scan pass.
const PASSED: usize = 4;

/// With so many times the rows between them, keys lie all over the table, and no more is asked: a
/// question costs as much as some hundred lookups.
const FAR: usize = 32;

/// A scan of the rows from one key to another, for the keys in order that lie in it.
pub(super) struct Beside {
    scan: Chunks,
    /// It is for the keys before this one.
    pub(super) to: usize,
    /// The newest keys were scanned.
    on: bool,
    /// The rows were found to lie all over the table.
    far: bool,
}

/// The first stretch of at least [`STRETCH`] rising keys from key `from` on; at the end if there is none.
fn stretch(keys: &[u8], ends: &[usize], from: usize) -> (usize, usize) {
    let mut start = from;
    for i in from + 1..ends.len() {
        if key_at(keys, ends, i - 1) >= key_at(keys, ends, i) {
            if i - start >= STRETCH {
                return (start, i);
            }
            start = i;
        }
    }
    match ends.len() - start >= STRETCH {
        true => (start, ends.len()),
        false => (ends.len(), ends.len()),
    }
}

/// Whether all keys are one stretch.
pub(super) fn is_rising(keys: &[u8], ends: &[usize]) -> bool {
    stretch(keys, ends, 0) == (0, ends.len())
}

/// Whether `keys` keys are scanned, where `among` rows lie from the first to the last.
fn is_close(keys: usize, among: Option<usize>) -> bool {
    among.is_some_and(|among| among <= PASSED * keys)
}

/// Whether `among` rows, or it is not known how many, lie so far apart that no later keys are close.
fn is_far(keys: usize, among: Option<usize>) -> bool {
    among.is_none_or(|among| among >= FAR * keys)
}

impl Beside {
    /// For the rows of `entries`.
    pub(super) fn new(entries: &Chunks) -> Self {
        Beside {
            scan: entries.beside(),
            to: 0,
            on: false,
            far: false,
        }
    }

    /// Chooses how the keys from `from` on are read: up to the one it answers each is looked up, and then up
    /// to `to` they are scanned.
    pub(super) fn plan(&mut self, keys: &[u8], ends: &[usize], from: usize) -> Result<usize> {
        self.on = false;
        self.to = ends.len();
        if self.far {
            return Ok(self.to);
        }
        let (start, end) = stretch(keys, ends, from);
        self.to = end;
        if start < end {
            let (first, last) = (key_at(keys, ends, start), key_at(keys, ends, end - 1));
            let among = self.scan.rows.among(first, last)?;
            self.on = is_close(end - start, among);
            self.know(end - start, among);
            if self.on {
                let of = |k: &[u8]| Bound::Included(k.to_vec());
                self.scan.again((of(first), of(last)));
                return Ok(start);
            }
        }
        Ok(end)
    }

    /// Notes that `among` rows lie where `keys` of them do, if that is known: where it is not, it will
    /// not be later.
    pub(super) fn know(&mut self, keys: usize, among: Option<usize>) {
        self.far |= is_far(keys, among);
    }

    /// The number of the row under `key`, the next of its keys.
    pub(super) fn find(&mut self, key: &[u8]) -> Result<usize> {
        while let Some(i) = self.scan.advance()? {
            match self.scan.chunk.row(i).0.cmp(key) {
                Ordering::Less => {}
                Ordering::Equal => return Ok(i),
                Ordering::Greater => break,
            }
        }
        Err(lost())
    }

    pub(super) fn row(&self, i: usize) -> &[u8] {
        self.scan.chunk.row(i).1
    }

    /// Adds row `i` and those after it under `keys`, its next ones, as far as they are at hand; answers
    /// how many of `keys` that were.
    pub(super) fn lend<'a, 'k>(
        &'a mut self,
        i: usize,
        keys: impl Iterator<Item = &'k [u8]>,
        rows: &mut Vec<&'a [u8]>,
    ) -> Result<usize> {
        let (chunk, mut at) = (&self.scan.chunk, i + 1);
        rows.push(chunk.row(i).1);
        let mut given = 0;
        'keys: for key in keys {
            while at < chunk.len() {
                let (k, row) = chunk.row(at);
                match k.cmp(key) {
                    Ordering::Less => at += 1,
                    Ordering::Equal => {
                        at += 1;
                        given += 1;
                        rows.push(row);
                        continue 'keys;
                    }
                    Ordering::Greater => return Err(lost()),
                }
            }
            break;
        }
        self.scan.next = at;
        Ok(given)
    }

    /// Whether many rows can be lent at once.
    pub(super) fn lends(&self) -> bool {
        self.on && self.scan.lends()
    }

    pub(super) fn rest(&mut self) {
        self.scan.pause();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stretches(keys: &[u32]) -> Vec<(usize, usize)> {
        let bytes: Vec<u8> = keys.iter().flat_map(|k| k.to_be_bytes()).collect();
        let ends: Vec<usize> = (1..=keys.len()).map(|i| 4 * i).collect();
        let (mut from, mut all) = (0, Vec::new());
        while from < keys.len() {
            let (start, end) = stretch(&bytes, &ends, from);
            assert!(start >= from && end > from);
            all.push((start, end));
            from = end;
        }
        all
    }

    #[test]
    fn close_rows_are_scanned_and_far_ones_not_asked_about_again() {
        let of = |among| (is_close(300, among), is_far(300, among));
        assert_eq!(of(Some(300)), (true, false));
        assert_eq!(of(Some(1_200)), (true, false));
        assert_eq!(of(Some(1_201)), (false, false));
        assert_eq!(of(Some(9_599)), (false, false));
        assert_eq!(of(Some(9_600)), (false, true));
        // As in a serializable transaction.
        assert_eq!(of(None), (false, true));
    }

    #[test]
    fn stretches_are_long_and_rise() {
        let n = STRETCH as u32;
        let up = |from: u32, n: u32| (from..from + n).collect::<Vec<_>>();
        assert_eq!(stretches(&up(5, n)), [(0, STRETCH)]);
        assert_eq!(stretches(&up(5, n - 1)), [(STRETCH - 1, STRETCH - 1)]);
        // The same key again ends one.
        let twice = [up(0, n), up(n - 1, n), up(3, 9), up(9_000, n), vec![1]].concat();
        let (a, b) = (STRETCH, 2 * STRETCH);
        assert_eq!(
            stretches(&twice),
            [(0, a), (a, b), (b, b + 9 + a), (b + a + 10, b + a + 10)]
        );
        let down: Vec<u32> = (0..3 * n).rev().collect();
        assert_eq!(stretches(&down), [(3 * a, 3 * a)]);
    }
}
