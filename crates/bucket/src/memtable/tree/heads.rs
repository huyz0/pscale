//! What a node keeps of its keys: a few bytes of each, side by side.

use std::cmp::Ordering;

/// The bytes of a key behind the first few, as a number in an order that agrees with the keys'.
pub(super) trait Head: Copy + Ord {
    /// The highest there is.
    const MAX: Self;
    fn of(key: &[u8], skip: usize) -> Self;
    /// How many of `heads` are below `head`, and how many are not above it.
    fn count<const N: usize>(heads: &[Self; N], head: Self) -> (usize, usize);
}

macro_rules! head {
    ($t:ty) => {
        impl Head for $t {
            const MAX: Self = <$t>::MAX;

            #[inline]
            fn of(key: &[u8], skip: usize) -> Self {
                const LEN: usize = size_of::<$t>();
                let rest = key.get(skip..).unwrap_or_default();
                if let Some(all) = rest.first_chunk() {
                    return <$t>::from_be_bytes(*all);
                }
                if rest.is_empty() {
                    return 0;
                }
                // Few are left where neighbours share all but the end of an integer.
                if let Some(last) = key.last_chunk() {
                    return <$t>::from_be_bytes(*last) << (8 * (LEN - rest.len()));
                }
                let mut some = [0; LEN];
                some[..rest.len()].copy_from_slice(rest);
                <$t>::from_be_bytes(some)
            }

            #[inline]
            fn count<const N: usize>(heads: &[Self; N], head: Self) -> (usize, usize) {
                let (mut below, mut up_to): (Self, Self) = (0, 0);
                for &h in heads {
                    below += <$t>::from(h < head);
                    up_to += <$t>::from(h <= head);
                }
                (below as usize, up_to as usize)
            }
        }
    };
}
head!(u32);
head!(u64);

/// How many bytes two keys have in common at their start.
pub(super) fn common(a: &[u8], b: &[u8]) -> usize {
    a.iter().zip(b).take_while(|(a, b)| a == b).count()
}

/// How many more bytes than its bounds a node's keys have in common to go by those.
const APART: usize = 2;

/// The heads of a node's keys, in order; the unused ones are the highest there are.
#[derive(Debug)]
pub(super) struct Heads<H, const N: usize> {
    pub(super) skip: u32,
    /// The first `skip` bytes are those of the node's keys only: a key searched for may differ in them.
    pub(super) open: bool,
    pub(super) of: [H; N],
}

impl<H: Head, const N: usize> Heads<H, N> {
    /// The heads of `keys`, which lie from `low` up to `high`.
    pub(super) fn new<'a>(
        keys: impl Iterator<Item = &'a [u8]> + Clone,
        low: Option<&[u8]>,
        high: Option<&[u8]>,
    ) -> Self {
        let first = keys.clone().next().unwrap_or_default();
        let own = common(first, keys.clone().last().unwrap_or_default());
        let bounds = low.zip(high).map(|(low, high)| common(low, high));
        // Bounds that lie far apart, such as in two tables, say little of the keys between them.
        let (skip, open) = match bounds {
            Some(all) if own < all + APART => (all, false),
            _ => (own, true),
        };
        let mut of = [H::MAX; N];
        of.iter_mut()
            .zip(keys)
            .for_each(|(h, k)| *h = H::of(k, skip));
        let skip = skip as u32;
        Self { skip, open, of }
    }

    /// The keys that may equal `key`, all before them below it and all after them above.
    /// `first` is the node's first key, of `n`.
    #[inline]
    pub(super) fn near<'a>(
        &self,
        key: &[u8],
        n: usize,
        first: impl FnOnce() -> &'a [u8],
    ) -> (usize, usize) {
        let skip = self.skip as usize;
        if self.open && skip > 0 {
            let start = &key[..key.len().min(skip)];
            match start.cmp(&first()[..skip]) {
                Ordering::Less => return (0, 0),
                Ordering::Equal => {}
                Ordering::Greater => return (n, n),
            }
        }
        let (below, up_to) = H::count(&self.of, H::of(key, skip));
        (below, up_to.min(n))
    }

    /// Adds the head of a key that goes in at `at` of `n`. False if it has less in common with the
    /// keys there, such as `other`, than they have: all heads are to be made again.
    pub(super) fn insert(&mut self, at: usize, n: usize, key: &[u8], other: &[u8]) -> bool {
        let skip = self.skip as usize;
        if self.open && common(key, other) < skip {
            return false;
        }
        self.of.copy_within(at..n, at + 1);
        self.of[at] = H::of(key, skip);
        true
    }
}
