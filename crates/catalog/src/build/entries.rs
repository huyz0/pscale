//! Entries of an index that is built, sorted before they are written.

use pscale_exec::Result;
use pscale_exec::memory::Reservation;

use crate::key;

/// The most bytes that they take.
const MOST: usize = 32 << 20;
/// The entries, and the bytes of keys and values, that there is room for first.
const FIRST: (usize, usize) = (128, 8 << 10);

/// Entries that are not written yet.
pub(super) struct Entries {
    bytes: Vec<u8>,
    all: Vec<Entry>,
    held: Reservation,
}

/// One entry: its key and its value are at `at` in the bytes.
struct Entry {
    /// The first bytes of its key behind what all have in common.
    head: u64,
    at: usize,
    key: usize,
    value: usize,
}

fn size((entries, bytes): (usize, usize)) -> usize {
    entries * size_of::<Entry>() + bytes
}

impl Entries {
    pub(super) fn new(held: Reservation) -> Self {
        Self {
            bytes: Vec::new(),
            all: Vec::new(),
            held,
        }
    }

    /// Adds one, unless they take as much memory as they may. An only one needs it.
    pub(super) fn push(&mut self, key: &[u8], value: &[u8]) -> Result<bool> {
        if !self.has_room(key.len() + value.len())? {
            return Ok(false);
        }
        let mut head = [0; 8];
        for (h, k) in head.iter_mut().zip(&key[key::PREFIX..]) {
            *h = *k;
        }
        self.all.push(Entry {
            head: u64::from_be_bytes(head),
            at: self.bytes.len(),
            key: key.len(),
            value: value.len(),
        });
        self.bytes.extend_from_slice(key);
        self.bytes.extend_from_slice(value);
        Ok(true)
    }

    /// Makes room for one more of so many bytes, if there may be.
    #[inline]
    fn has_room(&mut self, bytes: usize) -> Result<bool> {
        let (n, bytes) = (self.all.len() + 1, self.bytes.len() + bytes);
        if n <= self.all.capacity() && bytes <= self.bytes.capacity() {
            return Ok(true);
        }
        self.grow(n, bytes)
    }

    #[cold]
    fn grow(&mut self, n: usize, bytes: usize) -> Result<bool> {
        let grown = |has: usize, needs: usize, first: usize| match needs <= has {
            true => has,
            false => needs.max(2 * has).max(first),
        };
        let has = (self.all.capacity(), self.bytes.capacity());
        let to = (grown(has.0, n, FIRST.0), grown(has.1, bytes, FIRST.1));
        let is_first = self.all.is_empty();
        if size(to) > MOST && !is_first {
            return Ok(false);
        }
        // While they move they are there twice.
        if let Err(e) = self.held.resize(size(has) + size(to)) {
            return if is_first { Err(e) } else { Ok(false) };
        }
        self.all.reserve_exact(to.0 - self.all.len());
        self.bytes.reserve_exact(to.1 - self.bytes.len());
        self.held.resize(size(to))?;
        Ok(true)
    }

    /// Puts them in order of the keys, and equal ones as they came.
    pub(super) fn sort(&mut self) {
        let bytes = &self.bytes;
        let key = |e: &Entry| &bytes[e.at..e.at + e.key];
        self.all.sort_unstable_by(|a, b| {
            { a.head.cmp(&b.head) }
                .then_with(|| key(a).cmp(key(b)))
                .then(a.at.cmp(&b.at))
        });
    }

    /// The key and the value of each.
    pub(super) fn iter(&self) -> impl Iterator<Item = (&[u8], &[u8])> {
        let parts = |e: &Entry| self.bytes[e.at..e.at + e.key + e.value].split_at(e.key);
        self.all.iter().map(parts)
    }

    /// Forgets them, and keeps the room.
    pub(super) fn clear(&mut self) {
        self.bytes.clear();
        self.all.clear();
    }
}

#[cfg(test)]
mod tests {
    use pscale_exec::memory::MemoryBudget;

    use super::*;

    #[test]
    fn they_are_in_order_of_their_keys_and_equal_ones_as_they_came() {
        let mut e = Entries::new(MemoryBudget::new(1 << 20).reservation());
        let prefix = [7; key::PREFIX];
        let ends: [&[u8]; 8] = [
            b"long enough b",
            b"b",
            b"long enough a",
            b"",
            b"b",
            b"b\0",
            b"long eno",
            b"a",
        ];
        for (i, end) in ends.iter().enumerate() {
            assert_eq!(e.push(&[&prefix[..], end].concat(), &[i as u8]), Ok(true));
        }
        e.sort();
        let order: Vec<u8> = e.iter().map(|(_, v)| v[0]).collect();
        assert_eq!(order, [3, 7, 1, 4, 5, 6, 2, 0]);
        assert!(e.iter().is_sorted_by_key(|(k, _)| k.to_vec()));
        e.clear();
        assert_eq!(e.iter().count(), 0);
    }

    #[test]
    fn their_size_is_what_their_buffers_take() {
        assert_eq!(size((3, 5)), 3 * size_of::<Entry>() + 5);
    }

    #[test]
    fn they_grow_by_doubling() {
        let mut e = Entries::new(MemoryBudget::new(MOST).reservation());
        let (mut grown, mut had) = (0, (0, 0));
        for _ in 0..50_000 {
            assert_eq!(e.push(&[7; key::PREFIX + 8], &[1; 9]), Ok(true));
            let has = (e.all.capacity(), e.bytes.capacity());
            grown += usize::from(has != had);
            had = has;
        }
        assert!(grown < 30, "{grown} times");
    }

    #[test]
    fn they_take_what_memory_there_is() {
        let key = [7; key::PREFIX + 84];
        let fill = |e: &mut Entries| (0..).take_while(|_| e.push(&key, b"").unwrap()).count();
        let room = |limit| {
            let budget = MemoryBudget::new(limit);
            let mut e = Entries::new(budget.reservation());
            let n = fill(&mut e);
            let held = size((e.all.capacity(), e.bytes.capacity()));
            assert_eq!(budget.used(), held);
            e.clear();
            assert_eq!((fill(&mut e), budget.used()), (n, held), "the same again");
            drop(e);
            assert_eq!(budget.used(), 0);
            (n, held)
        };
        let (few, held) = room(1 << 20);
        assert!(
            (2_000..6_000).contains(&few) && held < 1 << 20,
            "{few} {held}"
        );
        let (many, held) = room(1 << 30);
        assert!(many > 100_000 && held <= MOST, "{many} {held}");
        // One has to go in.
        let budget = MemoryBudget::new(1_000);
        let mut e = Entries::new(budget.reservation());
        assert!(e.push(&key, b"").is_err());
        assert_eq!(budget.used(), 0);
        let mut e = Entries::new(MemoryBudget::new(1 << 30).reservation());
        assert_eq!(e.push(&vec![7; MOST], b""), Ok(true));
        assert_eq!(e.push(&key, &[0; 100]), Ok(false));
    }
}
