//! The search for a bit string in another. Postgres compares at each place, which takes the product
//! of both lengths where the two are alike; here the time is in proportion to their sum, since
//! nothing ends a search once it began.

use super::bits::{Bits, at, mask, word};
use super::bits_made::Shifted;

impl Bits<'_> {
    /// Where `part` first stands in it, counted from 1: 1 for one without bits, 0 for none.
    pub fn position(self, part: Bits<'_>) -> usize {
        if self.is_empty() || part.len() > self.len() {
            return 0;
        }
        let last = self.len() - part.len();
        // The first 64 bits of the part are looked for, and where they are the rest is compared.
        let head = part.len().min(64);
        let keep = u64::MAX.checked_shl(64 - head as u32).unwrap_or(0);
        let wanted = word(part.data, 0);
        // How many more bytes are compared before the search that never goes back takes over.
        let mut left = 64 + 4 * self.data.len();
        for i in 0..=last / 8 {
            let here = u128::from(word(self.data, i)) << 64
                | u128::from(self.data.get(i + 8).copied().unwrap_or(0)) << 56;
            for bit in 0..8 {
                if (((here << bit) >> 64) as u64 ^ wanted) & keep != 0 {
                    continue;
                }
                let from = i * 8 + bit;
                if from > last {
                    return 0;
                }
                if part.len() <= 64 || self.has(from, part, &mut left) {
                    return from + 1;
                }
                if left == 0 {
                    return find(self, part, from + 1).map_or(0, |at| at + 1);
                }
            }
        }
        0
    }

    /// Whether its bits from `from` on begin with those of `part`; it has as many. Takes from
    /// `left` how many bytes it compared.
    fn has(self, from: usize, part: Bits<'_>, left: &mut usize) -> bool {
        let shifted = Shifted::new(self.data, from);
        let last = part.data.len() - 1;
        let same = (part.data[..last].iter().enumerate())
            .take_while(|(i, b)| shifted.byte(*i) == **b)
            .count();
        *left = left.saturating_sub(same);
        same == last && shifted.byte(last) & mask(part.pad) == part.data[last]
    }

    /// Bit `n`, which it has.
    #[inline]
    fn at(self, n: usize) -> bool {
        self.data[n / 8] & at(n) != 0
    }
}

/// Where `part` first stands in `s` from bit `from` on: the two-way search of Crochemore and Perrin,
/// which compares each bit of `s` at most twice and keeps nothing.
pub(super) fn find(s: Bits<'_>, part: Bits<'_>, mut from: usize) -> Option<usize> {
    let n = part.len();
    let (cut, period) = greatest_suffix(part, true).max(greatest_suffix(part, false));
    // Whether it repeats itself after `period` bits from its beginning on; if not, a longer step is
    // as safe.
    let repeats = cut + period <= n && (0..cut).all(|i| part.at(i) == part.at(i + period));
    let period = if repeats {
        period
    } else {
        cut.max(n - cut) + 1
    };
    // How many of its first bits are known to be there, of one that repeats itself.
    let mut known = 0;
    while from + n <= s.len() {
        let same = |i: &usize| part.at(*i) == s.at(from + i);
        if let Some(i) = (cut.max(known)..n).find(|i| !same(i)) {
            from += i - cut + 1;
            known = 0;
        } else if (known..cut).rev().all(|i| same(&i)) {
            return Some(from);
        } else {
            from += period;
            known = if repeats { n - period } else { 0 };
        }
    }
    None
}

/// Where the greatest suffix of `part` begins, `up` or down, and its period.
fn greatest_suffix(part: Bits<'_>, up: bool) -> (usize, usize) {
    let (mut best, mut other, mut same, mut period) = (0, 1, 0, 1);
    while other + same < part.len() {
        let (a, b) = (part.at(other + same), part.at(best + same));
        if a == b {
            same += 1;
            if same == period {
                other += period;
                same = 0;
            }
        } else if a != up {
            // It is less: all so far is one period.
            other += same + 1;
            same = 0;
            period = other - best;
        } else {
            best = other;
            other += 1;
            (same, period) = (0, 1);
        }
    }
    (best, period)
}
