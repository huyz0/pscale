//! Entries of an index that is built, sorted before they are written.

use std::cmp::Ordering;

use pscale_exec::Result;
use pscale_exec::memory::Reservation;

use crate::key;

/// The most bytes that they take.
const MOST: usize = 64 << 20;
/// How many entries there is room for first.
const FIRST: usize = 128;
/// The bytes of the first block of keys and values, and of the largest: such a one is had again and again
/// from memory that is mapped already, and none is copied to grow.
const BLOCKS: (usize, usize) = (8 << 10, 1 << 20);

/// From so many on they are not sorted by comparisons.
const MANY: usize = 256;

/// Entries that are not written yet.
pub(super) struct Entries {
    blocks: Vec<Vec<u8>>,
    /// The block that is written now; those behind it are empty.
    block: usize,
    all: Vec<Entry>,
    held: Reservation,
    size: usize,
}

/// One entry: its key and behind it its value are in a block.
#[derive(Clone, Copy, Default)]
struct Entry {
    /// The first bytes of its key behind what all have in common.
    head: u128,
    block: u32,
    at: u32,
    key: u32,
    value: u32,
}

impl Entry {
    fn key(self, blocks: &[Vec<u8>]) -> &[u8] {
        &blocks[self.block as usize][self.at as usize..][..self.key as usize]
    }

    /// The order by whole keys, and of equal ones as they came.
    fn cmp(&self, b: &Self, blocks: &[Vec<u8>]) -> Ordering {
        let keys = self.key(blocks).cmp(b.key(blocks));
        keys.then((self.block, self.at).cmp(&(b.block, b.at)))
    }
}

/// Sorts by the heads, and leaves equal ones as they are: byte by byte from the last, but for those bytes
/// that all have in common, which are most of them.
fn by_head(entries: &mut [Entry]) {
    const BYTES: usize = size_of::<u128>();
    let first = entries.first().map_or(0, |e| e.head);
    let differs = entries.iter().fold(0, |d, e| d | (e.head ^ first));
    let mut scratch = vec![Entry::default(); entries.len()]; // ALLOC: held by the caller
    let mut is_back = true;
    for byte in (0..BYTES).filter(|b| differs >> (8 * b) & 0xFF != 0) {
        let (from, to) = match is_back {
            true => (&*entries, &mut scratch[..]),
            false => (&scratch[..], &mut *entries),
        };
        let digit = |e: &Entry| (e.head >> (8 * byte)) as u8 as usize;
        let mut starts = [0; 256];
        from.iter().for_each(|e| starts[digit(e)] += 1);
        let mut sum = 0;
        for start in &mut starts {
            sum += std::mem::replace(start, sum);
        }
        for e in from {
            let at = &mut starts[digit(e)];
            to[*at] = *e;
            *at += 1;
        }
        is_back = !is_back;
    }
    if !is_back {
        entries.copy_from_slice(&scratch);
    }
}

/// Sorts those with equal heads, which lie side by side, by their whole keys.
fn sort_equal(all: &mut [Entry], blocks: &[Vec<u8>]) {
    for same in all.chunk_by_mut(|a, b| a.head == b.head) {
        if same.len() > 1 {
            same.sort_unstable_by(|a, b| a.cmp(b, blocks));
        }
    }
}

impl Entries {
    pub(super) fn new(held: Reservation) -> Self {
        Self {
            blocks: Vec::new(),
            block: 0,
            all: Vec::new(),
            held,
            size: 0,
        }
    }

    /// Adds one, unless they take as much memory as they may. An only one needs it.
    #[inline]
    pub(super) fn push(&mut self, key: &[u8], value: &[u8]) -> Result<bool> {
        let bytes = key.len() + value.len();
        let block = self.blocks.get(self.block);
        let fits = block.is_some_and(|b| bytes <= b.capacity() - b.len());
        if (!fits || self.all.len() == self.all.capacity()) && !self.grow(fits, bytes)? {
            return Ok(false);
        }
        let mut head = [0; 16];
        let rest = &key[key::PREFIX..];
        match rest.first_chunk() {
            Some(all) => head = *all,
            None => head[..rest.len()].copy_from_slice(rest),
        }
        let block = &mut self.blocks[self.block];
        self.all.push(Entry {
            head: u128::from_be_bytes(head),
            block: self.block as u32,
            at: block.len() as u32,
            key: key.len() as u32,
            value: value.len() as u32,
        });
        block.extend_from_slice(key);
        block.extend_from_slice(value);
        Ok(true)
    }

    /// Makes room for one more of so many bytes, if there may be; `fits` if the block has it.
    #[cold]
    fn grow(&mut self, fits: bool, bytes: usize) -> Result<bool> {
        if !fits {
            let is_next = |b: &Vec<u8>| b.is_empty() && bytes <= b.capacity();
            let next = self.block + usize::from(self.blocks.get(self.block).is_some());
            if self.blocks.get(next).is_some_and(is_next) {
                self.block = next;
            } else {
                // Whatever is behind it is too small.
                let last = self.blocks.last().map_or(0, Vec::capacity);
                let new = (2 * last).clamp(BLOCKS.0, BLOCKS.1).max(bytes);
                if !self.takes(new, 0)? {
                    return Ok(false);
                }
                self.blocks.insert(next, Vec::with_capacity(new));
                self.block = next;
            }
        }
        let has = self.all.capacity();
        if self.all.len() == has {
            let size = size_of::<Entry>();
            // Much more at once if there may be, since they move each time, and are there twice then.
            let mut takes = |new: usize| {
                let took = self.takes((new - has) * size, has * size);
                took.map(|took| took.then_some(new))
            };
            let new = match has {
                0 => takes(FIRST)?,
                _ => takes(8 * has)?.map_or_else(|| takes(2 * has), |n| Ok(Some(n)))?,
            };
            let Some(new) = new else {
                return Ok(false);
            };
            self.all.reserve_exact(new - has);
            // They are there once again.
            self.held.resize(self.size)?;
        }
        Ok(true)
    }

    /// Has `bytes` more held, and `moved` beside them until the caller lets go of those, if there may be so many.
    fn takes(&mut self, bytes: usize, moved: usize) -> Result<bool> {
        let (is_first, size) = (self.all.is_empty(), self.size + bytes);
        if size > MOST && !is_first {
            return Ok(false);
        }
        if let Err(e) = self.held.resize(size + moved) {
            return if is_first { Err(e) } else { Ok(false) };
        }
        self.size = size;
        Ok(true)
    }

    /// Puts them in order of the keys, and equal ones as they came.
    pub(super) fn sort(&mut self) {
        let Self { all, blocks, .. } = self;
        let scratch = all.len() * size_of::<Entry>();
        let blocks = &blocks[..];
        if all.is_sorted_by_key(|e| e.head) {
            sort_equal(all, blocks);
        } else if all.len() >= MANY && self.held.resize(self.size + scratch).is_ok() {
            by_head(all);
            sort_equal(all, blocks);
            // To less than before: that is never refused.
            let _ = self.held.resize(self.size);
        } else {
            all.sort_unstable_by(|a, b| a.head.cmp(&b.head).then_with(|| a.cmp(b, blocks)));
        }
    }

    /// The key and the value of each, and whether the key is for certain above the one before.
    pub(super) fn iter(&self) -> impl Iterator<Item = (&[u8], &[u8], bool)> {
        let mut before = None;
        self.all.iter().map(move |e| {
            let entry = &self.blocks[e.block as usize][e.at as usize..];
            let (key, value) = entry[..(e.key + e.value) as usize].split_at(e.key as usize);
            let rises = before.replace(e.head).is_some_and(|b| b < e.head);
            (key, value, rises)
        })
    }

    /// Forgets them, and keeps the room.
    pub(super) fn clear(&mut self) {
        self.blocks.iter_mut().for_each(Vec::clear);
        self.block = 0;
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
        let order: Vec<u8> = e.iter().map(|(_, v, _)| v[0]).collect();
        assert_eq!(order, [3, 7, 1, 4, 5, 6, 2, 0]);
        assert!(e.iter().is_sorted_by_key(|(k, ..)| k.to_vec()));
        e.clear();
        assert_eq!(e.iter().count(), 0);
    }

    /// Keys of a few bytes, or with much in common, or neither, that rise, fall or do neither: sorted by
    /// comparisons and not, against the standard library's sort of the whole.
    #[test]
    fn many_are_sorted_as_few() {
        let mut r = pscale_sim::Entropy::new(7);
        for (n, left) in [(MANY - 1, 1 << 24), (3_000, 1 << 24), (3_000, 0)] {
            for shape in 0..6 {
                let budget = MemoryBudget::new(1 << 24);
                let mut e = Entries::new(budget.reservation());
                let mut want = Vec::new();
                for i in 0..n {
                    let end = match shape {
                        0 => (i as u64).to_be_bytes().to_vec(),
                        1 => ((n - i) as u16).to_be_bytes().to_vec(),
                        2 => r.below(1 << 40).to_be_bytes().to_vec(),
                        3 => [&[1; 20][..], &r.below(500).to_be_bytes()].concat(),
                        4 => vec![0; r.below(20) as usize],
                        _ => [
                            &r.below(9).to_be_bytes()[..],
                            &r.below(9).to_be_bytes(),
                            b"x",
                        ]
                        .concat(),
                    };
                    let key = [&[7; key::PREFIX][..], &end].concat();
                    assert_eq!(e.push(&key, &(i as u32).to_be_bytes()), Ok(true));
                    want.push((key, (i as u32).to_be_bytes()));
                }
                let (used, mut others) = (e.held.bytes(), budget.reservation());
                others
                    .resize((1 << 24) - used - left.min((1 << 24) - used))
                    .unwrap();
                e.sort();
                assert_eq!(e.held.bytes(), used);
                want.sort();
                let got: Vec<_> = e.iter().collect();
                assert_eq!(got.len(), n);
                for (i, ((k, v), (key, value, rises))) in want.iter().zip(got).enumerate() {
                    assert_eq!((&k[..], &v[..]), (key, value), "shape {shape}, {i}");
                    assert!(!rises || want[i - 1].0 < *k);
                }
            }
        }
    }

    /// What their buffers take.
    fn size(e: &Entries) -> usize {
        let blocks = e.blocks.iter().map(Vec::capacity).sum::<usize>();
        e.all.capacity() * size_of::<Entry>() + blocks
    }

    #[test]
    fn they_grow_by_doubling() {
        let mut e = Entries::new(MemoryBudget::new(MOST).reservation());
        let (mut grown, mut had) = (0, (0, 0));
        for _ in 0..50_000 {
            assert_eq!(e.push(&[7; key::PREFIX + 8], &[1; 9]), Ok(true));
            let has = (e.all.capacity(), e.blocks.len());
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
            let held = size(&e);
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
