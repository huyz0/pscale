//! Key heads: for a sorted run of keys that all begin with one prefix, the few bytes of each
//! after it, side by side as integers ([SST format](../../../docs/design/sst-format.md) §3). A
//! point read finds its place by comparing integers on a few neighbouring cache lines, where a
//! search over the keys themselves waits for a line at each.

/// The longest prefix a run is said to share; a longer one is cut to this.
pub(crate) const MAX_PREFIX: usize = u8::MAX as usize;

/// Below this many heads a search counts instead of halving: it is what one pass of a few SIMD
/// registers does without a mispredicted branch.
const COUNTED: usize = 64;

/// How many leading bytes `a` and `b` share.
#[inline]
pub(crate) fn common_prefix(a: &[u8], b: &[u8]) -> usize {
    let (x, _) = a.as_chunks::<8>();
    let (y, _) = b.as_chunks::<8>();
    for (i, (x, y)) in x.iter().zip(y).enumerate() {
        let differ = u64::from_le_bytes(*x) ^ u64::from_le_bytes(*y);
        if differ != 0 {
            return i * 8 + differ.trailing_zeros() as usize / 8;
        }
    }
    let done = x.len().min(y.len()) * 8;
    let same = |(x, y): &(&u8, &u8)| x == y;
    done + a[done..].iter().zip(&b[done..]).take_while(same).count()
}

/// The first eight bytes of `b` as a big-endian number, zeros in the place of those past its end:
/// a few loads, where a copy of so many bytes as there are would be a call.
#[inline]
pub(crate) fn first_word(b: &[u8]) -> u64 {
    if let Some(whole) = b.first_chunk() {
        return u64::from_be_bytes(*whole);
    }
    let up = 8 * (8 - b.len());
    if let (Some(first), Some(last)) = (b.first_chunk(), b.last_chunk()) {
        // The two overlap in bytes both give the same place.
        return u64::from(u32::from_be_bytes(*first)) << 32
            | u64::from(u32::from_be_bytes(*last)) << up;
    }
    b.iter()
        .fold(0, |w, &b| w << 8 | u64::from(b))
        .unbounded_shl(up as u32)
}

/// The `width` (at most 8) bytes of `key` from `prefix` on as a big-endian number, zeros in the
/// place of those past its end: two keys of one prefix compare as their heads do, unless those
/// are equal.
#[inline]
pub(crate) fn head(key: &[u8], prefix: usize, width: usize) -> u64 {
    debug_assert!((1..=8).contains(&width));
    first_word(key.get(prefix..).unwrap_or(&[])) >> (64 - 8 * width)
}

macro_rules! search {
    ($search:ident, $T:ty) => {
        /// How many of the ascending `heads` are below `head`.
        #[inline]
        fn $search(heads: &[u8], head: u64) -> usize {
            let (mut run, _) = heads.as_chunks::<{ size_of::<$T>() }>();
            let head = head as $T;
            let mut before = 0;
            while run.len() > COUNTED {
                let (low, high) = run.split_at(run.len() / 2);
                let up = <$T>::from_le_bytes(high[0]) < head;
                before += if up { low.len() } else { 0 };
                run = if up { high } else { low };
            }
            let below = |h: &[u8; size_of::<$T>()]| <$T>::from(<$T>::from_le_bytes(*h) < head);
            before + run.iter().map(below).sum::<$T>() as usize
        }
    };
}
search!(below16, u16);
search!(below32, u32);
search!(below64, u64);

/// A run's heads, borrowed: `width` (2, 4 or 8) little-endian bytes each, ascending.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Heads<'a> {
    bytes: &'a [u8],
    width: usize,
}

impl<'a> Heads<'a> {
    /// None if there is no such width.
    #[inline]
    pub(crate) fn new(bytes: &'a [u8], width: usize) -> Option<Self> {
        matches!(width, 2 | 4 | 8).then_some(Heads { bytes, width })
    }

    /// How many are below `head`, which has this width too.
    #[inline]
    pub(crate) fn below(&self, head: u64) -> usize {
        match self.width {
            2 => below16(self.bytes, head),
            4 => below32(self.bytes, head),
            _ => below64(self.bytes, head),
        }
    }

    /// The same if the first `from` are known to be: quick if few more are.
    #[inline]
    pub(crate) fn below_from(&self, mut from: usize, head: u64) -> usize {
        if from == 0 {
            return self.below(head);
        }
        let mut step = 1;
        while self.get(from + step - 1).is_some_and(|h| h < head) {
            from += step;
            step *= 2;
        }
        // The first of these is not below, or there is none, `step` further on at most.
        let to = self.bytes.len().min((from + step - 1) * self.width);
        let some = Heads {
            bytes: &self.bytes[from * self.width..to],
            ..*self
        };
        from + some.below(head)
    }

    /// Head `i`, if there are as many.
    #[inline]
    pub(crate) fn get(&self, i: usize) -> Option<u64> {
        let at = i * self.width;
        let b = self.bytes.get(at..at + self.width)?;
        let mut whole = [0; 8];
        whole[..b.len()].copy_from_slice(b);
        Some(u64::from_le_bytes(whole))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::cmp_key;

    #[test]
    fn prefixes_are_counted_past_and_inside_words() {
        let a: Vec<u8> = (0..40).collect();
        for n in 0..=40 {
            assert_eq!(common_prefix(&a, &a[..n]), n);
            assert_eq!(common_prefix(&a[..n], &a), n);
            if n < 40 {
                let mut b = a.clone();
                b[n] ^= 0x80;
                assert_eq!(common_prefix(&a, &b), n);
            }
        }
    }

    #[test]
    fn keys_compare_as_slices_do() {
        // Every pair of keys of up to 18 bytes that end, or differ, at any place.
        let mut keys: Vec<Vec<u8>> = vec![];
        for n in 0..=18usize {
            for (at, byte) in (0..n).flat_map(|i| [(i, 0), (i, 0x80), (i, 0xFF)]) {
                let mut k = vec![0; n];
                k[at] = byte;
                keys.push(k);
            }
            keys.push(vec![0; n]);
        }
        for a in &keys {
            let mut padded = [&a[..], &[0; 8]].concat();
            padded.truncate(8);
            assert_eq!(first_word(a).to_be_bytes()[..], padded[..]);
            for b in &keys {
                assert_eq!(cmp_key(a, b), a.cmp(b), "{a:?} {b:?}");
            }
        }
    }

    #[test]
    fn heads_are_padded_and_ordered_as_their_keys() {
        assert_eq!(head(b"ab\x01\x02\x03", 2, 2), 0x0102);
        assert_eq!(head(b"ab\x01\x02\x03", 2, 4), 0x0102_0300);
        assert_eq!(
            head(b"ab\x01\x02\x03\x04\x05\x06\x07\x08\x09", 2, 8),
            0x0102_0304_0506_0708
        );
        assert_eq!(head(b"ab", 2, 4), 0);
        assert_eq!(head(b"a", 2, 4), 0, "a key shorter than the prefix");
    }

    #[test]
    fn a_search_counts_the_heads_below() {
        for width in [2usize, 4, 8] {
            let top = u64::MAX >> (64 - 8 * width);
            for n in [0usize, 1, 2, 63, 64, 65, 127, 128, 129, 130, 1000] {
                // Runs of three equal heads, from 0 to the largest there is.
                let mut all: Vec<u64> = (0..n).map(|i| (i as u64 / 3) * 7).collect();
                if let Some(last) = all.last_mut() {
                    *last = top;
                }
                let mut bytes = Vec::new();
                all.iter()
                    .for_each(|h| bytes.extend_from_slice(&h.to_le_bytes()[..width]));
                let heads = Heads::new(&bytes, width).unwrap();
                for &at in all.iter().chain(&[0, 1, top - 1, top]) {
                    for h in [at.saturating_sub(1), at, at.saturating_add(1).min(top)] {
                        let want = all.iter().filter(|&&x| x < h).count();
                        assert_eq!(heads.below(h), want, "{h} of {n}, {width} wide");
                        for from in [0, want / 2, want.saturating_sub(1), want] {
                            assert_eq!(heads.below_from(from, h), want, "{h} from {from}");
                        }
                    }
                }
                assert!((0..n).all(|i| heads.get(i) == Some(all[i])));
                assert_eq!(heads.get(n), None);
            }
        }
        assert!(Heads::new(&[], 3).is_none() && Heads::new(&[], 0).is_none());
    }
}
