//! Which and how many of a transaction's writes are in a range.

use std::ops::Bound::Unbounded;

use super::WriteSet;
use crate::Reads;
use crate::filled::Strip;

/// So many writes are looked at, if there are more than four times as many.
const LOOKS: usize = 1_024;

/// A number that has nothing to do with `i`'s neighbours'.
fn mixed(i: usize) -> usize {
    let h = (i as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    (((h ^ (h >> 29)).wrapping_mul(0xBF58_476D_1CE4_E5B9)) >> 32) as usize
}

impl WriteSet {
    /// Whether it has a write of a key in `reads`. The fewer of the two are gone
    /// through, if the writes are in order, else they are.
    pub(crate) fn has_any(&self, reads: &Reads) -> bool {
        if self.is_ordered() && reads.len() < self.len() {
            let mut each = reads.bounds();
            return each.any(|(a, b)| self.range(a, b, usize::MAX).next().is_some());
        }
        let sheets = || self.filled.strips((Unbounded, Unbounded), usize::MAX);
        self.log.iter().any(|l| reads.covers(&l.write.0))
            || sheets()
                .flat_map(Strip::rows)
                .any(|(key, _)| reads.covers(key))
    }

    /// About how many writes are of keys that `is_in`; of few exactly. Many are cut into [`LOOKS`] parts,
    /// and one of each is looked at, now here and now there in it, as rows and entries of indexes
    /// come by turns.
    pub(crate) fn count(&self, is_in: impl Fn(&[u8]) -> bool) -> usize {
        let n = self.len();
        let is_in = |at: usize| self.write(at as u32).is_some_and(|w| is_in(w.0.0));
        if n <= 4 * LOOKS {
            return (0..n).filter(|&i| is_in(i)).count();
        }
        let at = |i: usize| {
            let (from, to) = (i * n / LOOKS, (i + 1) * n / LOOKS);
            from + mixed(i) % (to - from)
        };
        (0..LOOKS).filter(|&i| is_in(at(i))).count() * n / LOOKS
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::KeyId;

    #[test]
    fn writes_that_come_by_turns_are_told_apart() {
        for n in [0, 1, 700, 1_024, 2_691, 3_000, 4_575, 10_091, 200_000] {
            for of in 2..6 {
                let mut w = WriteSet::default();
                for i in 0..n {
                    let key = [&[(i % of) as u8][..], &u32::to_be_bytes(i as u32)].concat();
                    w.put(KeyId::default(), None, &key, None);
                }
                for kind in 0..of {
                    let found = w.count(|k| k[0] == kind as u8);
                    let near = if n <= 4 * LOOKS { 1 } else { n / of / 3 };
                    assert!(found.abs_diff(n / of) <= near, "{found} of {n} / {of}");
                }
            }
        }
    }
}
