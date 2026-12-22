//! Unsigned integers of 512 bits, for sums of squares of `numeric` values:
//! what the variance aggregates add up is wider than an `i128`, though
//! what they give is not.

use std::cmp::Ordering;

const LIMBS: usize = 8;
/// The largest power of ten in a `u64`.
const TENS: u32 = 19;

/// A number, least significant 64 bits first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Wide([u64; LIMBS]);

impl From<u128> for Wide {
    fn from(v: u128) -> Wide {
        let mut w = Wide::default();
        (w.0[0], w.0[1]) = (v as u64, (v >> 64) as u64);
        w
    }
}

/// The low 128 bits and the high ones.
impl From<(u128, u128)> for Wide {
    fn from((low, high): (u128, u128)) -> Wide {
        let mut w = Wide::from(low);
        (w.0[2], w.0[3]) = (high as u64, (high >> 64) as u64);
        w
    }
}

impl PartialOrd for Wide {
    fn partial_cmp(&self, o: &Wide) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}

impl Ord for Wide {
    fn cmp(&self, o: &Wide) -> Ordering {
        self.0.iter().rev().cmp(o.0.iter().rev())
    }
}

impl Wide {
    /// `v` squared.
    pub(crate) fn square(v: u128) -> Wide {
        let (l, h) = (v & u128::from(u64::MAX), v >> 64);
        let mut w = Wide::from(l * l);
        let high = h * h;
        (w.0[2], w.0[3]) = (high as u64, (high >> 64) as u64);
        // Twice `l * h`, 64 bits up.
        let cross = l * h;
        let twice = [cross << 1, cross >> 127];
        let mut carry = 0u128;
        let parts = [twice[0] as u64, (twice[0] >> 64) as u64, twice[1] as u64];
        for (limb, part) in w.0[1..4].iter_mut().zip(parts) {
            carry += u128::from(*limb) + u128::from(part);
            *limb = carry as u64;
            carry >>= 64;
        }
        w
    }

    pub(crate) fn from_limbs(low: &[u64; 4]) -> Wide {
        let mut w = Wide::default();
        w.0[..4].copy_from_slice(low);
        w
    }

    pub(crate) fn limbs(&self) -> &[u64; LIMBS] {
        &self.0
    }

    /// The low 256 bits.
    pub(crate) fn low(&self) -> [u64; 4] {
        std::array::from_fn(|i| self.0[i])
    }

    /// All of a product.
    pub(crate) fn product(a: &[u64; 4], b: &[u64; 4]) -> Wide {
        let mut w = Wide::default();
        for (i, a) in a.iter().enumerate() {
            let mut carry = 0u128;
            for (j, b) in b.iter().enumerate() {
                carry += u128::from(*a) * u128::from(*b) + u128::from(w.0[i + j]);
                w.0[i + j] = carry as u64;
                carry >>= 64;
            }
            w.0[i + 4] = carry as u64;
        }
        w
    }

    /// Times `2^bits`, without what is past 512 bits.
    pub(crate) fn shifted_up(&self, bits: u32) -> Wide {
        let (limbs, bits) = ((bits / 64) as usize, bits % 64);
        let at = |i: usize| i.checked_sub(limbs).map_or(0, |i| self.0[i]);
        Wide(std::array::from_fn(|i| match (bits, i) {
            (0, _) => at(i),
            (_, 0) => at(0) << bits,
            _ => at(i) << bits | at(i - 1) >> (64 - bits),
        }))
    }

    /// The whole part of a division by `2^bits`.
    pub(crate) fn shifted_down(&self, bits: u32) -> Wide {
        let (limbs, bits) = ((bits / 64) as usize, bits % 64);
        let at = |i: usize| self.0.get(i + limbs).copied().unwrap_or(0);
        Wide(std::array::from_fn(|i| match bits {
            0 => at(i),
            _ => at(i) >> bits | at(i + 1) << (64 - bits),
        }))
    }

    pub(crate) fn is_zero(&self) -> bool {
        *self == Wide::default()
    }

    /// How many bits it takes.
    pub(crate) fn bits(&self) -> u32 {
        let top = self.0.iter().rposition(|&l| l != 0);
        top.map_or(0, |i| 64 * (i as u32 + 1) - self.0[i].leading_zeros())
    }

    /// `None` past 512 bits, as the others.
    pub(crate) fn checked_add(mut self, o: &Wide) -> Option<Wide> {
        let mut carry = false;
        for (a, b) in self.0.iter_mut().zip(o.0) {
            let (s, c) = a.overflowing_add(b);
            let (s, d) = s.overflowing_add(carry.into());
            (*a, carry) = (s, c || d);
        }
        (!carry).then_some(self)
    }

    /// `None` where `o` is larger.
    pub(crate) fn checked_sub(mut self, o: &Wide) -> Option<Wide> {
        let mut borrow = false;
        for (a, b) in self.0.iter_mut().zip(o.0) {
            let (s, c) = a.overflowing_sub(b);
            let (s, d) = s.overflowing_sub(borrow.into());
            (*a, borrow) = (s, c || d);
        }
        (!borrow).then_some(self)
    }

    pub(crate) fn checked_mul(mut self, by: u64) -> Option<Wide> {
        let mut carry = 0u128;
        for a in &mut self.0 {
            carry += u128::from(*a) * u128::from(by);
            *a = carry as u64;
            carry >>= 64;
        }
        (carry == 0).then_some(self)
    }

    /// Times `10^n`.
    pub(crate) fn checked_mul_ten(mut self, mut n: u32) -> Option<Wide> {
        while n > 0 {
            // Zero stays zero, however large `n` is.
            if self.is_zero() {
                return Some(self);
            }
            let step = n.min(TENS);
            self = self.checked_mul(10u64.pow(step))?;
            n -= step;
        }
        Some(self)
    }

    /// The whole part of a division by `d`, which is not zero.
    pub(crate) fn div(mut self, d: u64) -> Wide {
        let mut rest = 0u128;
        for a in self.0.iter_mut().rev() {
            rest = rest << 64 | u128::from(*a);
            *a = (rest / u128::from(d)) as u64;
            rest %= u128::from(d);
        }
        self
    }

    /// The whole part of a division by `d`, which is not zero: Knuth's
    /// algorithm D, 64 bits of the quotient at a time.
    pub(crate) fn div_wide(self, d: &Wide) -> Wide {
        let n = d.bits().div_ceil(64) as usize;
        if n == 1 {
            return self.div(d.0[0]);
        }
        // Both moved up until the divisor's highest bit is set, which keeps
        // a guess at a part of the quotient within two of it.
        let up = d.0[n - 1].leading_zeros();
        let by = d.shifted_up(up);
        let (first, second) = (u128::from(by.0[n - 1]), by.0[n - 2]);
        let mut rest = [0; LIMBS + 1];
        rest[..LIMBS].copy_from_slice(&self.shifted_up(up).0);
        if up > 0 {
            rest[LIMBS] = self.0[LIMBS - 1] >> (64 - up);
        }
        let mut out = Wide::default();
        for j in (0..=LIMBS - n).rev() {
            let top = u128::from(rest[j + n]) << 64 | u128::from(rest[j + n - 1]);
            let (mut guess, mut left) = (top / first, top % first);
            while guess >> 64 != 0
                || guess * u128::from(second) > (left << 64 | u128::from(rest[j + n - 2]))
            {
                (guess, left) = (guess - 1, left + first);
                if left >> 64 != 0 {
                    break;
                }
            }
            let (mut carry, mut borrow) = (0u128, false);
            for i in 0..=n {
                carry += guess * u128::from(by.0.get(i).copied().filter(|_| i < n).unwrap_or(0));
                let (v, a) = rest[j + i].overflowing_sub(carry as u64);
                let (v, b) = v.overflowing_sub(borrow.into());
                (rest[j + i], borrow) = (v, a || b);
                carry >>= 64;
            }
            if borrow {
                guess -= 1;
                let mut carry = 0u128;
                for i in 0..=n {
                    let add = if i < n { by.0[i] } else { 0 };
                    carry += u128::from(rest[j + i]) + u128::from(add);
                    rest[j + i] = carry as u64;
                    carry >>= 64;
                }
            }
            out.0[j] = guess as u64;
        }
        out
    }

    /// The whole part of a division by `10^n`.
    pub(crate) fn div_ten(mut self, mut n: u32) -> Wide {
        while n > 0 && !self.is_zero() {
            let step = n.min(TENS);
            self = self.div(10u64.pow(step));
            n -= step;
        }
        self
    }

    /// The low 128 bits and the high ones; `None` past 256.
    pub(crate) fn to_halves(self) -> Option<(u128, u128)> {
        let [a, b, c, d, rest @ ..] = self.0;
        let half = |l, h| u128::from(h) << 64 | u128::from(l);
        (rest == [0; LIMBS - 4]).then_some((half(a, b), half(c, d)))
    }

    pub(crate) fn to_u128(self) -> Option<u128> {
        let [a, b, rest @ ..] = self.0;
        (rest == [0; LIMBS - 2]).then_some(u128::from(b) << 64 | u128::from(a))
    }

    /// As the magnitude of an `i128`; `None` past 127 bits.
    pub(crate) fn to_u127(self) -> Option<u128> {
        self.to_u128().filter(|v| v >> 127 == 0)
    }

    /// The nearest integer to its square root; `None` past 127 bits.
    pub(crate) fn sqrt(self) -> Option<u128> {
        let floor = match self.to_u128() {
            Some(v) => {
                let floor = floor_sqrt(v);
                return Some(floor + u128::from(v - floor * floor > floor));
            }
            None if self.bits() > 254 => return None,
            None => self.floor_sqrt(),
        };
        // Above `floor + 1/2` where what is left is more than `floor`.
        let left = self.checked_sub(&Wide::square(floor))?;
        Some(floor + u128::from(left > Wide::from(floor)))
    }

    /// The root of what has more than 128 bits: a guess as a double has
    /// some 50 of its bits right, and each step doubles them.
    fn floor_sqrt(&self) -> u128 {
        let mut root = self.to_f64().sqrt() as u128;
        loop {
            let square = Wide::square(root);
            let (above, off) = match self.checked_sub(&square) {
                Some(off) => (true, off),
                None => (false, square.checked_sub(self).unwrap_or_default()),
            };
            match (above, (off.to_f64() / (2.0 * root as f64)) as u128) {
                (_, 0) => break,
                (true, step) => root += step,
                (false, step) => root -= step,
            }
        }
        while Wide::square(root) > *self {
            root -= 1;
        }
        while Wide::square(root + 1) <= *self {
            root += 1;
        }
        root
    }

    fn to_f64(self) -> f64 {
        let limbs = self.0.iter().rev();
        limbs.fold(0.0, |v, &l| v * 2f64.powi(64) + l as f64)
    }
}

/// The whole part of a square root.
fn floor_sqrt(v: u128) -> u128 {
    // At most 2^64 - 1, which the conversion holds to.
    let mut root = (v as f64).sqrt() as u64;
    let square = |r: u64| u128::from(r) * u128::from(r);
    if root > 1 << 26 {
        // The guess is off by a part in 2^52 of it, so what is left fits.
        let off = v.wrapping_sub(square(root)) as i128;
        root = root.saturating_add_signed((off as f64 / (2.0 * root as f64)) as i64);
    }
    while square(root) > v {
        root -= 1;
    }
    while root < u64::MAX && square(root + 1) <= v {
        root += 1;
    }
    root.into()
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn wide(v: [u64; 4]) -> Wide {
        let mut w = Wide::default();
        w.0[..4].copy_from_slice(&v);
        w
    }

    proptest! {
        #[test]
        fn arithmetic_agrees_with_its_inverse(v in any::<[u64; 4]>(), o in any::<[u64; 4]>(), by in 1u64.., n in 0u32..70) {
            let (a, b) = (wide(v), wide(o));
            let sum = a.checked_add(&b).unwrap();
            prop_assert_eq!(sum.checked_sub(&b), Some(a));
            prop_assert_eq!(a.checked_mul(by).unwrap().div(by), a);
            prop_assert_eq!(a.checked_mul_ten(n).unwrap().div_ten(n), a);
            prop_assert_eq!(a.checked_sub(&b).is_none(), a < b);
            prop_assert_eq!(Wide::from(a.to_halves().unwrap()), a);
        }

        #[test]
        fn a_division_undoes_a_product(v in any::<[u64; 4]>(), o in any::<[u64; 4]>(), r in any::<[u64; 4]>(), cut in 0u32..250, bits in 0u32..256) {
            // Of any width, and with the limbs of all ones that make a guess miss.
            let by = Wide::from_limbs(&o.map(|l| if l % 3 == 0 { u64::MAX } else { l })).shifted_down(cut);
            prop_assume!(!by.is_zero());
            let a = Wide::from_limbs(&v.map(|l| if l % 5 == 0 { u64::MAX } else { l }));
            let product = Wide::product(&a.low(), &by.low());
            prop_assert_eq!(product.div_wide(&by), a);
            let rest = Wide::from_limbs(&r);
            let above = product.checked_add(&if rest < by { rest } else { by.checked_sub(&Wide::from(1)).unwrap() });
            prop_assert_eq!(above.map(|w| w.div_wide(&by)).unwrap_or(a), a);
            prop_assert_eq!(a.shifted_up(bits).shifted_down(bits), a);
            prop_assert_eq!(a.shifted_down(bits), a.div_wide(&Wide::from(1).shifted_up(bits)));
        }

        #[test]
        fn small_numbers_are_as_u128(a in any::<u64>(), b in 1u64..) {
            let wide = Wide::from(u128::from(a) * u128::from(b));
            prop_assert_eq!(Wide::from(u128::from(a)).checked_mul(b), Some(wide));
            prop_assert_eq!(Wide::square(a.into()).to_u128(), Some(u128::from(a) * u128::from(a)));
            let w = Wide::from(u128::from(a));
            prop_assert_eq!(w.div(b).to_u128(), Some(u128::from(a / b)));
            prop_assert_eq!(w.bits(), 64 - a.leading_zeros());
        }

        #[test]
        fn a_root_is_the_nearest(root in 1u128..1 << 127, up in any::<u128>()) {
            let square = Wide::square(root);
            prop_assert_eq!(square.sqrt(), Some(root));
            // Up to `root` above the square it is still the nearest.
            let above = square.checked_add(&Wide::from(up % (root + 1))).unwrap();
            prop_assert_eq!(above.sqrt(), Some(root));
            let next = square.checked_add(&Wide::from(root + 1)).unwrap();
            prop_assert_eq!(next.sqrt(), Some(root + 1));
            let below = square.checked_sub(&Wide::from(up % root)).unwrap();
            prop_assert_eq!(below.sqrt(), Some(root));
        }
    }

    #[test]
    fn past_512_bits_is_refused() {
        let max = Wide([u64::MAX; LIMBS]);
        assert_eq!(max.bits(), 512);
        assert_eq!(max.checked_add(&Wide::from(1)), None);
        assert_eq!(max.checked_mul(2), None);
        assert_eq!(max.checked_mul_ten(1), None);
        assert_eq!(max.sqrt(), None);
        assert_eq!(max.to_u128(), None);
        assert_eq!(max.to_halves(), None);
        assert_eq!(
            Wide::default().checked_mul_ten(u32::MAX),
            Some(Wide::default())
        );
        assert_eq!(Wide::default().sqrt(), Some(0));
        assert_eq!(Wide::default().bits(), 0);
    }
}
