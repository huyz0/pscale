//! The rows that a joined write has found: a join may give one several times, and it is changed once.

use std::hash::{BuildHasher, Hasher};

use foldhash::fast::FixedState;
use hashbrown::HashTable;
use pscale_exec::memory::Reservation;

use crate::error::Result;

/// The keys of rows, each once, charged to the statement.
pub(super) struct Seen {
    /// The keys, one behind the other.
    bytes: Vec<u8>,
    keys: Vec<Key>,
    /// Places in `keys`.
    index: HashTable<u32>,
    held: Reservation,
}

struct Key {
    start: usize,
    end: usize,
    /// Not so once the row turned out not to be written: another match may be.
    taken: bool,
}

impl Seen {
    pub(super) fn new(held: Reservation) -> Self {
        Seen {
            bytes: Vec::new(),
            keys: Vec::new(),
            index: HashTable::new(),
            held,
        }
    }

    /// Takes `key`; returns its place, or `None` if it is taken.
    pub(super) fn take(&mut self, key: &[u8]) -> Result<Option<u32>> {
        let (bytes, keys) = (&self.bytes, &mut self.keys);
        let hash = hash(key);
        let is = |at: &u32| bytes[range(&keys[*at as usize])] == *key;
        if let Some(at) = self.index.find(hash, is) {
            let taken = std::mem::replace(&mut keys[*at as usize].taken, true);
            return Ok((!taken).then_some(*at));
        }
        let at = keys.len() as u32;
        let rehash = |at: &u32| self::hash(&bytes[range(&keys[*at as usize])]);
        self.index.insert_unique(hash, at, rehash);
        let start = self.bytes.len();
        self.bytes.extend_from_slice(key);
        self.keys.push(Key {
            start,
            end: self.bytes.len(),
            taken: true,
        });
        self.held.resize(self.room())?;
        Ok(Some(at))
    }

    /// The row at `at`, as [`Seen::take`] said, was not written.
    pub(super) fn give_back(&mut self, at: u32) {
        self.keys[at as usize].taken = false;
    }

    /// Bytes allocated.
    fn room(&self) -> usize {
        let index = self.index.capacity() * (size_of::<u32>() + 1);
        self.bytes.capacity() + self.keys.capacity() * size_of::<Key>() + index
    }
}

/// How many rows of a joined write are asked for together. A row that is not written after all makes
/// those behind it be built again, so after one there is a row at a time, and then twice as many each
/// time that all are written: however many are not, about as many rows are built again as are done.
pub(super) struct Stretch(usize);

impl Default for Stretch {
    fn default() -> Self {
        Stretch(usize::MAX)
    }
}

impl Stretch {
    pub(super) fn is_full(&self, rows: usize) -> bool {
        rows >= self.0
    }

    /// A list ran, to its end or not.
    pub(super) fn ran(&mut self, stopped: bool) {
        self.0 = match stopped {
            true => 1,
            false => self.0.saturating_mul(2),
        };
    }
}

fn range(k: &Key) -> std::ops::Range<usize> {
    k.start..k.end
}

fn hash(key: &[u8]) -> u64 {
    let mut h = FixedState::with_seed(0x7073_6361_6c65_0003).build_hasher();
    h.write(key);
    h.finish()
}

#[cfg(test)]
mod tests {
    use pscale_exec::memory::MemoryBudget;

    use super::*;

    #[test]
    fn a_key_is_taken_once_until_it_is_given_back() {
        let budget = MemoryBudget::new(1 << 20);
        let mut seen = Seen::new(budget.reservation());
        for i in 0..5_000_u32 {
            let key = format!("{i}");
            assert_eq!(seen.take(key.as_bytes()).unwrap(), Some(i));
        }
        assert!(budget.used() >= 5_000 * (4 + size_of::<Key>()));
        for i in (0..5_000_u32).step_by(7) {
            let key = format!("{i}");
            assert_eq!(seen.take(key.as_bytes()).unwrap(), None);
            seen.give_back(i);
            assert_eq!(seen.take(key.as_bytes()).unwrap(), Some(i));
            assert_eq!(seen.take(key.as_bytes()).unwrap(), None);
        }
        assert_eq!(seen.take(b"").unwrap(), Some(5_000));
        drop(seen);
        assert_eq!(budget.used(), 0);
    }

    /// How many rows are built for `n` of a batch, of which those that `gone` says are not written.
    fn built(n: usize, gone: impl Fn(usize) -> bool) -> usize {
        let (mut stretch, mut built, mut i, mut from) = (Stretch::default(), 0, 0, 0);
        while i < n {
            i += 1;
            built += 1;
            if stretch.is_full(i - from) || i == n {
                let stop = (from..i).find(|r| gone(*r));
                stretch.ran(stop.is_some());
                i = stop.map_or(i, |r| r + 1);
                from = i;
            }
        }
        built
    }

    #[test]
    fn rows_that_are_not_written_do_not_have_the_others_built_again_and_again() {
        assert_eq!(built(2_048, |_| false), 2_048);
        assert!(built(2_048, |_| true) <= 2 * 2_048);
        for every in [2, 3, 10, 100, 1_000] {
            let built = built(2_048, |r| r % every == 0);
            assert!(built <= 4 * 2_048, "every {every}th: {built}");
        }
    }

    #[test]
    fn keys_past_the_memory_are_refused() {
        let budget = MemoryBudget::new(10_000);
        let mut seen = Seen::new(budget.reservation());
        let took = (0..1_000_u32).map(|i| seen.take(&i.to_be_bytes()));
        assert!(took.into_iter().any(|r| r.is_err()));
    }
}
