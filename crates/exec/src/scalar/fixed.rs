//! Fixed-point numbers of 256 bits, 224 of them after the point, with the
//! exponential and the logarithm that `numeric` takes: some 64 decimal
//! digits after the point, where an answer has at most 38 in all.

use std::sync::LazyLock;

use super::wide::Wide;

/// The bits after the point.
const POINT: u32 = 224;
/// A magnitude, least significant 64 bits first.
type Mag = [u64; 4];

const ONE: Mag = [0, 0, 0, 1 << 32];
const LN_2: Mag = [
    0x7298b62d8a0d175b,
    0x03f2f6af40f34326,
    0xd1cf79abc9e3b398,
    0x00000000b17217f7,
];
const LN_10: Mag = [
    0x6977e43a0f187a08,
    0x0b4c28a38a3fb3e7,
    0xaaa2b05ba95b58ae,
    0x000000024d763776,
];
/// The most a number may be for its power of e to be worth taking.
const LARGEST: f64 = 1e6;

/// How much nearer to 1 than to 0 a number is, in bits, for its logarithm to
/// come from what it is off by.
const NEAR: u32 = 17;

/// A number and its sign.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Fixed {
    pub(crate) negative: bool,
    mag: Mag,
    /// Bits that the point is further left by: a logarithm near 0 has as
    /// many digits as another.
    more: u32,
}

fn add(a: Mag, b: Mag) -> Mag {
    let (mut out, mut carry) = (a, false);
    for (o, b) in out.iter_mut().zip(b) {
        let (s, c) = o.overflowing_add(b);
        let (s, d) = s.overflowing_add(carry.into());
        (*o, carry) = (s, c || d);
    }
    debug_assert!(!carry);
    out
}

/// `a - b`, where `b` is not above `a`.
fn sub(a: Mag, b: Mag) -> Mag {
    let (mut out, mut borrow) = (a, false);
    for (o, b) in out.iter_mut().zip(b) {
        let (s, c) = o.overflowing_sub(b);
        let (s, d) = s.overflowing_sub(borrow.into());
        (*o, borrow) = (s, c || d);
    }
    debug_assert!(!borrow);
    out
}

fn less(a: &Mag, b: &Mag) -> bool {
    a.iter().rev().lt(b.iter().rev())
}

fn halved(a: Mag) -> Mag {
    std::array::from_fn(|i| a[i] >> 1 | a.get(i + 1).map_or(0, |h| h << 63))
}

fn times(a: Mag, by: u64) -> Mag {
    let mut carry = 0u128;
    a.map(|limb| {
        carry += u128::from(limb) * u128::from(by);
        let low = carry as u64;
        carry >>= 64;
        low
    })
}

/// The product, cut to the last bit.
fn mul(a: &Mag, b: &Mag) -> Mag {
    let product = Wide::product(a, b);
    let p = product.limbs();
    std::array::from_fn(|i| p[i + 3] >> 32 | p[i + 4] << 32)
}

fn to_f64(a: &Mag) -> f64 {
    let limbs = a.iter().rev();
    limbs.fold(0.0, |v, &l| v * 2f64.powi(64) + l as f64) * 2f64.powi(-(POINT as i32))
}

/// Powers of e: of sixteenths, of 256ths and of 4096ths; and `1 / n!`.
struct Tables {
    powers: [[Mag; 16]; 3],
    factorials: [Mag; 17],
}

static TABLES: LazyLock<Tables> = LazyLock::new(|| {
    let mut factorials = [ONE; 17];
    for n in 1..17 {
        factorials[n] = Wide::from_limbs(&factorials[n - 1]).div(n as u64).low();
    }
    // By the series alone, for as long as its terms count.
    let power = |x: Mag| {
        let (mut sum, mut term, mut n) = (ONE, ONE, 1);
        while term != [0; 4] {
            term = Wide::from_limbs(&mul(&term, &x)).div(n).low();
            sum = add(sum, term);
            n += 1;
        }
        sum
    };
    let powers = [4u32, 8, 12]
        .map(|bits| std::array::from_fn(|i| power([0, 0, 0, (i as u64) << (32 - bits)])));
    Tables { powers, factorials }
});

/// `e^x` for an `x` below 1.
fn exp(x: Mag) -> Mag {
    let t = &*TABLES;
    let top = x[3];
    let rest = [x[0], x[1], x[2], top & 0xF_FFFF];
    let (last, others) = t.factorials.split_last().expect("there are some");
    let series = others
        .iter()
        .rev()
        .fold(*last, |sum, c| add(mul(&sum, &rest), *c));
    [28, 24, 20]
        .into_iter()
        .zip(&t.powers)
        .fold(series, |e, (shift, powers)| {
            match (top >> shift & 15) as usize {
                0 => e,
                i => mul(&e, &powers[i]),
            }
        })
}

impl Fixed {
    /// `mantissa / 10^scale`, which is below 2^31.
    pub(crate) fn new(mantissa: i128, scale: u32) -> Fixed {
        let m = Wide::from(mantissa.unsigned_abs()).shifted_up(POINT);
        Fixed {
            negative: mantissa < 0,
            mag: m.div_ten(scale).low(),
            more: 0,
        }
    }

    /// The natural logarithm of `mantissa / 10^scale`, which is above 0.
    pub(crate) fn ln(mantissa: u128, scale: u32) -> Fixed {
        if let Some(ln) = Fixed::ln_near_one(mantissa, scale) {
            return ln;
        }
        // A power of ten that is as wide as a divisor may be.
        let near = scale.min(76);
        let ten = Wide::from(1).checked_mul_ten(near).expect("253 bits");
        // The number as `part * 2^k`, with a part near 1.
        let log2 = (mantissa as f64).log2() - f64::from(near) * std::f64::consts::LOG2_10;
        let k = (log2 + 0.5).floor() as i32;
        let up = Wide::from(mantissa).shifted_up((POINT as i32 - k) as u32);
        let part = up.div_wide(&ten).low();
        // A first logarithm to 53 bits, and the logarithm of what is off:
        // 2 atanh(z), of which two terms count.
        let first = to_f64(&part).ln();
        let bits = (first.abs() * 2f64.powi(120)) as u128;
        let first = Fixed {
            more: 0,
            negative: first < 0.0,
            mag: Wide::from(bits).shifted_up(POINT - 120).low(),
        };
        let guess = if first.negative {
            halved(exp(sub(LN_2, first.mag)))
        } else {
            exp(first.mag)
        };
        let negative = less(&part, &guess);
        let off = if negative {
            sub(guess, part)
        } else {
            sub(part, guess)
        };
        let off = Wide::from_limbs(&off).shifted_up(POINT);
        let z = off.div_wide(&Wide::from_limbs(&add(part, guess))).low();
        let cube = mul(&mul(&z, &z), &z);
        let sum = add(z, Wide::from_limbs(&cube).div(3).low());
        let rest = Fixed {
            more: 0,
            negative,
            mag: add(sum, sum),
        };
        let twos = Fixed {
            more: 0,
            negative: k < 0,
            mag: times(LN_2, k.unsigned_abs().into()),
        };
        let tens = Fixed {
            more: 0,
            negative: true,
            mag: times(LN_10, (scale - near).into()),
        };
        twos.plus(first).plus(rest).plus(tens)
    }

    /// [`Fixed::ln`] of a number within some 2^-[`NEAR`] of 1.
    fn ln_near_one(mantissa: u128, scale: u32) -> Option<Fixed> {
        let one = 10u128.checked_pow(scale)?;
        let sum = Wide::from(one).checked_add(&Wide::from(mantissa))?;
        let off = Wide::from(mantissa.abs_diff(one));
        let more = sum.bits() - off.bits();
        if more < NEAR {
            return None;
        }
        if off.is_zero() {
            return Some(Fixed::new(0, 0));
        }
        // 2 atanh(z), where z is what it is off by over the sum: below 2.
        let z = off.shifted_up(POINT + more).div_wide(&sum).low();
        let square = Wide::from_limbs(&mul(&z, &z)).shifted_down(2 * more).low();
        // The next term is below 2^-240 of the first.
        let series = (0..8).rev().fold([0; 4], |sum, n| {
            let term = Wide::from_limbs(&ONE).div(2 * n + 1).low();
            add(mul(&sum, &square), term)
        });
        let half = mul(&z, &series);
        Some(Fixed {
            negative: mantissa < one,
            mag: add(half, half),
            more,
        })
    }

    /// The sum of two whose point is at its place.
    fn plus(self, o: Fixed) -> Fixed {
        debug_assert_eq!((self.more, o.more), (0, 0));
        if self.negative == o.negative {
            return Fixed {
                mag: add(self.mag, o.mag),
                ..self
            };
        }
        if less(&self.mag, &o.mag) {
            return Fixed {
                mag: sub(o.mag, self.mag),
                ..o
            };
        }
        Fixed {
            mag: sub(self.mag, o.mag),
            ..self
        }
    }

    /// Times `mantissa / 10^scale`; `None` above a million.
    pub(crate) fn times(self, mantissa: i128, scale: u32) -> Option<Fixed> {
        let by = Wide::from(mantissa.unsigned_abs());
        let product = Wide::product(&self.mag, &by.low());
        let product = product.shifted_down(self.more).div_ten(scale);
        let mag = product.low();
        (product == Wide::from_limbs(&mag) && to_f64(&mag) < LARGEST).then_some(Fixed {
            negative: self.negative != (mantissa < 0),
            mag,
            more: 0,
        })
    }

    /// Its magnitude times `10^scale` to the nearest integer; `None` past
    /// 127 bits.
    pub(crate) fn digits(self, scale: u32) -> Option<u128> {
        let w = Wide::from_limbs(&self.mag).checked_mul_ten(scale)?;
        let point = POINT + self.more;
        let half = Wide::from(1).shifted_up(point - 1);
        w.checked_add(&half)?.shifted_down(point).to_u127()
    }

    /// Its magnitude over `o`'s, times `10^scale`, to the nearest integer;
    /// `None` past 127 bits, and where `o` is 0.
    pub(crate) fn ratio(self, o: Fixed, scale: u32) -> Option<u128> {
        if o.is_zero() {
            return None;
        }
        let w = Wide::from_limbs(&self.mag).checked_mul_ten(scale)?;
        // Both to the same point.
        let up = o.more.saturating_sub(self.more);
        if w.bits() + up > 512 {
            return None;
        }
        let w = w.shifted_up(up);
        let by = Wide::from_limbs(&o.mag).shifted_up(self.more.saturating_sub(o.more));
        let half = by.shifted_down(1);
        w.checked_add(&half)?.div_wide(&by).to_u127()
    }

    pub(crate) fn is_zero(self) -> bool {
        self.mag == [0; 4]
    }

    /// `e` to its power, times `10^scale`, to the nearest integer; `None`
    /// past 127 bits. It is at most a million.
    pub(crate) fn exp_digits(self, scale: u32) -> Option<u128> {
        let x = self.plus(Fixed {
            more: 0,
            negative: false,
            mag: times(LN_10, scale.into()),
        });
        if x.negative {
            // Above one half it is nearest to 1.
            return Some(less(&x.mag, &LN_2).into());
        }
        let mut twos = (to_f64(&x.mag) / std::f64::consts::LN_2) as u64;
        if less(&x.mag, &times(LN_2, twos)) {
            twos -= 1;
        }
        if twos > 126 {
            return None;
        }
        let part = sub(x.mag, times(LN_2, twos));
        let e = Wide::from_limbs(&exp(part));
        let doubled = e.shifted_down(POINT - 1 - twos as u32);
        let nearest = doubled.checked_add(&Wide::from(1))?;
        nearest.shifted_down(1).to_u127()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The constants are their own logarithms.
    #[test]
    fn the_constants_are_what_the_series_gives() {
        // The error of a sum of a few numbers, each cut to a bit.
        let near = |a: Mag, b: Mag| {
            let off = if less(&a, &b) { sub(b, a) } else { sub(a, b) };
            assert!(less(&off, &[1 << 16, 0, 0, 0]), "{a:x?} {b:x?}");
        };
        near(exp(LN_2), [0, 0, 0, 2 << 32]);
        near(
            mul(&exp(sub(LN_10, times(LN_2, 3))), &[0, 0, 0, 8 << 32]),
            [0, 0, 0, 10 << 32],
        );
        near(Fixed::ln(10, 0).mag, LN_10);
        near(Fixed::ln(1_000_000, 5).mag, LN_10);
        assert!(Fixed::ln(1, 0).is_zero());
        let small = Fixed::ln(1, 1_000);
        assert!(small.negative);
        near(small.mag, times(LN_10, 1_000));
    }

    #[test]
    fn powers_of_e_undo_logarithms() {
        for (m, s) in [
            (1u128, 0),
            (7, 0),
            (3, 1),
            (99, 2),
            (12_345_678_901_234_567_890, 10),
        ] {
            let ln = Fixed::ln(m, s);
            let digits = ln.exp_digits(s + 10).unwrap();
            assert_eq!(digits, m * 10u128.pow(10), "{m} {s}");
        }
        assert_eq!(Fixed::new(-1, 0).exp_digits(0), Some(0));
        assert_eq!(Fixed::new(-5, 1).exp_digits(0), Some(1));
        assert_eq!(Fixed::new(89, 0).exp_digits(0), None);
        assert_eq!(Fixed::new(1, 0).times(i128::MAX, 0).map(|f| f.mag), None);
        assert_eq!(Fixed::new(1, 0).ratio(Fixed::new(0, 0), 0), None);
        assert_eq!(Fixed::new(2, 0).ratio(Fixed::new(3, 0), 3), Some(667));
    }
}
