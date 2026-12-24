//! Rows that an index finds and that lie side by side in their table: one scan reads them, which costs a
//! sixth of looking up each.

use std::cmp::Ordering;
use std::ops::Bound;

use pscale_exec::Result;

use super::chunks::Chunks;
use super::keys::{key_at, lost};

/// A stretch of fewer keys is looked up: how many rows lie between them is not known so well.
const STRETCH: usize = 256;

/// A scan may have at most so many times the rows it finds.
const PASSED: usize = 4;

/// The same for one from the last row back, in halves: it reads parts of long rows twice.
const PASSED_BACK: usize = 3;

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

/// Keys that all rise, or all fall.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stretch {
    from: usize,
    to: usize,
    falls: bool,
}

/// The first stretch of at least [`STRETCH`] keys from key `from` on.
fn stretch(keys: &[u8], ends: &[usize], mut from: usize) -> Option<Stretch> {
    // How each key lies to the one before it.
    let mut way = Ordering::Equal;
    for i in from + 1..ends.len() {
        let next = key_at(keys, ends, i).cmp(key_at(keys, ends, i - 1));
        if next == way && way != Ordering::Equal {
            continue;
        }
        if i - from >= STRETCH {
            return Some(Stretch::new(from, i, way));
        }
        // The last key may be the first of a stretch the other way.
        from = if next == Ordering::Equal { i } else { i - 1 };
        way = next;
    }
    (ends.len().saturating_sub(from) >= STRETCH).then(|| Stretch::new(from, ends.len(), way))
}

impl Stretch {
    fn new(from: usize, to: usize, way: Ordering) -> Self {
        let falls = way == Ordering::Less;
        Stretch { from, to, falls }
    }
}

/// Whether all keys are one stretch.
pub(super) fn is_stretch(keys: &[u8], ends: &[usize]) -> bool {
    stretch(keys, ends, 0).is_some_and(|s| (s.from, s.to) == (0, ends.len()))
}

/// Whether `keys` keys that fall, or rise, are scanned, where `among` rows lie from the first to the last.
fn is_close(keys: usize, falls: bool, among: Option<usize>) -> bool {
    let most = match falls {
        false => PASSED * keys,
        true => PASSED_BACK * keys / 2,
    };
    among.is_some_and(|among| among <= most)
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
        let Some(s) = stretch(keys, ends, from) else {
            return Ok(self.to);
        };
        self.to = s.to;
        let (mut first, mut last) = (key_at(keys, ends, s.from), key_at(keys, ends, s.to - 1));
        if s.falls {
            (first, last) = (last, first);
        }
        let among = self.scan.rows.among(first, last)?;
        self.on = is_close(s.to - s.from, s.falls, among);
        self.know(s.to - s.from, among);
        if !self.on {
            return Ok(s.to);
        }
        let of = |k: &[u8]| Bound::Included(k.to_vec());
        self.scan.set_backward(s.falls);
        self.scan.again((of(first), of(last)));
        Ok(s.from)
    }

    /// Notes that `among` rows lie where `keys` of them do, if that is known: where it is not, it will
    /// not be later.
    pub(super) fn know(&mut self, keys: usize, among: Option<usize>) {
        self.far |= is_far(keys, among);
    }

    /// Whether the scan meets row `row` before it is at `key`, when it is there, or after it.
    fn meets(&self, row: &[u8], key: &[u8]) -> Ordering {
        match self.scan.is_backward() {
            false => row.cmp(key),
            true => key.cmp(row),
        }
    }

    /// The number of the row under `key`, the next of its keys.
    pub(super) fn find(&mut self, key: &[u8]) -> Result<usize> {
        while let Some(i) = self.scan.advance()? {
            match self.meets(self.scan.chunk.row(i).0, key) {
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
        rows.push(self.scan.chunk.row(i).1);
        let (mut at, mut given) = (self.scan.after(i), 0);
        'keys: for key in keys {
            while let Some(i) = self.scan.held_at(at) {
                let (k, row) = self.scan.chunk.row(i);
                match self.meets(k, key) {
                    Ordering::Less => at = self.scan.after(i),
                    Ordering::Equal => {
                        at = self.scan.after(i);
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

    /// Where each begins and ends, and whether it falls.
    fn stretches(keys: &[u32]) -> Vec<(usize, usize, bool)> {
        let bytes: Vec<u8> = keys.iter().flat_map(|k| k.to_be_bytes()).collect();
        let ends: Vec<usize> = (1..=keys.len()).map(|i| 4 * i).collect();
        let (mut from, mut all) = (0, Vec::new());
        while let Some(s) = stretch(&bytes, &ends, from) {
            assert!(s.from >= from && s.to > s.from);
            all.push((s.from, s.to, s.falls));
            from = s.to;
        }
        all
    }

    #[test]
    fn close_rows_are_scanned_and_far_ones_not_asked_about_again() {
        let of = |among| (is_close(300, false, among), is_far(300, among));
        assert_eq!(of(Some(300)), (true, false));
        assert_eq!(of(Some(1_200)), (true, false));
        assert_eq!(of(Some(1_201)), (false, false));
        assert_eq!(of(Some(9_599)), (false, false));
        assert_eq!(of(Some(9_600)), (false, true));
        // As in a serializable transaction.
        assert_eq!(of(None), (false, true));
        assert!(is_close(300, true, Some(450)) && !is_close(300, true, Some(451)));
    }

    #[test]
    fn stretches_are_long_and_go_one_way() {
        let (n, a) = (STRETCH as u32, STRETCH);
        let up = |from: u32, n: u32| (from..from + n).collect::<Vec<_>>();
        let down = |from: u32, n: u32| (from..from + n).rev().collect::<Vec<_>>();
        assert_eq!(stretches(&[]), []);
        assert_eq!(stretches(&up(5, n)), [(0, a, false)]);
        assert_eq!(stretches(&down(5, n)), [(0, a, true)]);
        assert_eq!(stretches(&up(5, n - 1)), []);
        assert_eq!(stretches(&down(5, n - 1)), []);
        // The same key again ends one.
        let twice = [up(0, n), up(n - 1, n), up(3, 9), up(9_000, n), vec![1]].concat();
        let (b, c) = (2 * a, 2 * a + 9 + a);
        assert_eq!(
            stretches(&twice),
            [(0, a, false), (a, b, false), (b, c, false)]
        );
        // So does a turn, whose key is of both.
        let turns = [up(0, 9), down(0, n - 1), up(1, n - 1)].concat();
        assert_eq!(stretches(&turns), [(7 + a, 7 + b, false)]);
        let same = vec![7; 3 * a];
        assert_eq!(stretches(&same), []);
    }
}
