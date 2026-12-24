//! The shortest decimal digits that read back as a float: Ulf Adams's Ryu
//! as Postgres carries it (`src/common/d2s.c`). Where Rust's formatter
//! accepts a decimal exactly halfway between two floats, relying on the
//! reader to round it to even, Postgres's Ryu does not, and of two equally
//! near candidates it takes the even one.
//!
//! Both widths share the tables: `real` takes the upper halves of `double`'s.

/// Bits kept of `2^k / 5^i` and of `5^i`.
const INV_BITS: i32 = 122;
const POW_BITS: i32 = 121;

/// `ceil(log2(5^e))`, 1 for 0.
const fn pow5_bits(e: i32) -> i32 {
    ((e as u32 * 1_217_359) >> 19) as i32 + 1
}

/// `floor(log10(2^e))`.
fn log10_pow2(e: i32) -> i32 {
    ((e as u32 * 78_913) >> 18) as i32
}

/// `floor(log10(5^e))`.
fn log10_pow5(e: i32) -> i32 {
    ((e as u32 * 732_923) >> 20) as i32
}

/// Limbs of the numbers the tables are cut from: over 1,000 bits.
const LIMBS: usize = 32;

/// The 128 bits of `n` from bit `at` up.
const fn window(n: &[u32; LIMBS], at: i32) -> u128 {
    let mut out = 0u128;
    let mut b = 0;
    while b < 5 {
        let limb = at.div_euclid(32) + b;
        if limb >= 0 && limb < LIMBS as i32 {
            let shift = b * 32 - at.rem_euclid(32);
            let v = n[limb as usize] as u128;
            out |= if shift < 0 {
                v >> -shift
            } else if shift < 128 {
                v << shift
            } else {
                0
            };
        }
        b += 1;
    }
    out
}

/// `floor(5^i / 2^(bits(5^i) - 121))`, for each negative power of two.
static POW5: [u128; 326] = {
    let mut t = [0u128; 326];
    let mut n = [0u32; LIMBS];
    n[0] = 1;
    let mut i = 0;
    while i < t.len() {
        let drop = pow5_bits(i as i32) - POW_BITS;
        t[i] = window(&n, drop);
        let (mut j, mut carry) = (0, 0u64);
        while j < LIMBS {
            let v = n[j] as u64 * 5 + carry;
            n[j] = v as u32;
            carry = v >> 32;
            j += 1;
        }
        i += 1;
    }
    t
};

/// `floor(2^(bits(5^i) - 1 + 122) / 5^i) + 1`. Dividing `2^1023` by five
/// again and again floors to the same bits as dividing once by `5^i`.
static INV_POW5: [u128; 292] = {
    let mut t = [0u128; 292];
    let mut n = [0u32; LIMBS];
    n[LIMBS - 1] = 1 << 31;
    let mut i = 0;
    while i < t.len() {
        let k = pow5_bits(i as i32) - 1 + INV_BITS;
        t[i] = window(&n, 1023 - k) + 1;
        let (mut j, mut rest) = (LIMBS, 0u64);
        while j > 0 {
            j -= 1;
            let v = (rest << 32) | n[j] as u64;
            n[j] = (v / 5) as u32;
            rest = v % 5;
        }
        i += 1;
    }
    t
};

/// `m * mul / 2^shift`, for `shift` of at least 64.
fn mul_shift(m: u64, mul: u128, shift: i32) -> u64 {
    let low = u128::from(m) * u128::from(mul as u64);
    let high = u128::from(m) * (mul >> 64);
    (((low >> 64) + high) >> (shift - 64)) as u64
}

fn multiple_of_pow5(mut v: u64, p: i32) -> bool {
    let mut n = 0;
    while n < p && v.is_multiple_of(5) {
        v /= 5;
        n += 1;
    }
    n == p
}

/// Digits and exponent of a decimal: `digits * 10^exp`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Decimal {
    /// The digits as an integer.
    pub digits: u64,
    /// The power of ten.
    pub exp: i32,
}

/// The shortest decimal strictly between the midpoints around
/// `m * 2^e`, the one nearest to it. `uneven` is set for a power of two,
/// whose lower neighbour is half as far away.
fn shortest(m: u64, e: i32, uneven: bool) -> Decimal {
    // Two more bits hold the midpoints: `mv - 2` (or `- 1`) and `mv + 2`.
    let e2 = e - 2;
    let mv = 4 * m;
    let mp = mv + 2;
    let mm = mv - 2 + u64::from(uneven);
    let (mut vr, mut vp, mut vm);
    let mut exact = false;
    let mut exp;
    if e2 >= 0 {
        let q = log10_pow2(e2) - i32::from(e2 > 3);
        let shift = -e2 + q + INV_BITS + pow5_bits(q) - 1;
        exp = q;
        let mul = INV_POW5[q as usize];
        (vr, vp, vm) = (
            mul_shift(mv, mul, shift),
            mul_shift(mp, mul, shift),
            mul_shift(mm, mul, shift),
        );
        // Past 5^21 none of the three can be a multiple of 5^q.
        if q <= 21 {
            if mv.is_multiple_of(5) {
                exact = multiple_of_pow5(mv, q);
            } else {
                vp -= u64::from(multiple_of_pow5(mp, q));
            }
        }
    } else {
        let q = log10_pow5(-e2) - i32::from(-e2 > 1);
        let i = -e2 - q;
        let shift = q - (pow5_bits(i) - POW_BITS);
        exp = q + e2;
        let mul = POW5[i as usize];
        (vr, vp, vm) = (
            mul_shift(mv, mul, shift),
            mul_shift(mp, mul, shift),
            mul_shift(mm, mul, shift),
        );
        if q <= 1 {
            exact = true;
            vp -= 1;
        } else if q < 63 {
            exact = mv.trailing_zeros() as i32 >= q - 1;
        }
    }
    // Digits go while another decimal of that length lies between the
    // bounds. `exact`: every digit removed before `last` was zero.
    let mut last = 0;
    if !exact && vp / 100 > vm / 100 {
        last = vr % 100 / 10;
        (vr, vp, vm) = (vr / 100, vp / 100, vm / 100);
        exp += 2;
    }
    while vp / 10 > vm / 10 {
        exact &= last == 0;
        last = vr % 10;
        (vr, vp, vm) = (vr / 10, vp / 10, vm / 10);
        exp += 1;
    }
    let up = last > 5 || (last == 5 && !(exact && vr.is_multiple_of(2)));
    Decimal {
        digits: vr + u64::from(vr == vm || up),
        exp,
    }
}

/// `m * mul / 2^shift`, for `shift` of at least 32.
fn mul_shift_small(m: u32, mul: u64, shift: i32) -> u32 {
    let low = u64::from(m) * (mul & 0xffff_ffff);
    let high = u64::from(m) * (mul >> 32);
    (((low >> 32) + high) >> (shift - 32)) as u32
}

/// `m * 2^e2 / 10^q`, the factor in 64 bits: rounded up again, as the whole one is.
fn div_small(m: u32, q: i32, e2: i32) -> u32 {
    let mul = (INV_POW5[q as usize] >> 64) as u64 + 1;
    mul_shift_small(m, mul, -e2 + q + INV_BITS - 64 + pow5_bits(q) - 1)
}

/// `m * 5^i / 2^q`, likewise.
fn mul_small(m: u32, i: i32, q: i32) -> u32 {
    let mul = (POW5[i as usize] >> 64) as u64;
    mul_shift_small(m, mul, q - (pow5_bits(i) - (POW_BITS - 64)))
}

/// [`shortest`] for `real`, whose numbers fit in 32 bits once a digit more is gone: that one is
/// looked up where it is the last to go (`f2s.c`).
fn shortest_small(m: u32, e: i32, uneven: bool) -> Decimal {
    let e2 = e - 2;
    let mv = 4 * m;
    let mp = mv + 2;
    let mm = mv - 2 + u32::from(uneven);
    let mut last = 0;
    let mut exact = false;
    let (mut vr, mut vp, mut vm, mut exp);
    if e2 >= 0 {
        let q = log10_pow2(e2);
        exp = q;
        (vr, vp, vm) = (
            div_small(mv, q, e2),
            div_small(mp, q, e2),
            div_small(mm, q, e2),
        );
        if q > 0 && (vp - 1) / 10 <= vm / 10 {
            last = div_small(mv, q - 1, e2) % 10;
        }
        // 5^10 is more than any of the three has.
        if q <= 9 {
            if mv.is_multiple_of(5) {
                exact = multiple_of_pow5(mv.into(), q);
            } else {
                vp -= u32::from(multiple_of_pow5(mp.into(), q));
            }
        }
    } else {
        let q = log10_pow5(-e2);
        let i = -e2 - q;
        exp = q + e2;
        (vr, vp, vm) = (
            mul_small(mv, i, q),
            mul_small(mp, i, q),
            mul_small(mm, i, q),
        );
        if q > 0 && (vp - 1) / 10 <= vm / 10 {
            last = mul_small(mv, i + 1, q - 1) % 10;
        }
        if q <= 1 {
            exact = true;
            vp -= 1;
        } else if q < 31 {
            exact = mv.trailing_zeros() as i32 >= q - 1;
        }
    }
    while vp / 10 > vm / 10 {
        exact &= last == 0;
        last = vr % 10;
        (vr, vp, vm) = (vr / 10, vp / 10, vm / 10);
        exp += 1;
    }
    let up = last > 5 || (last == 5 && !(exact && vr.is_multiple_of(2)));
    Decimal {
        digits: u64::from(vr + u32::from(vr == vm || up)),
        exp,
    }
}

/// Drops the zeros at the end of an integer's digits.
pub fn strip(mut digits: u64) -> Decimal {
    let mut exp = 0;
    while digits.is_multiple_of(100) && digits != 0 {
        digits /= 100;
        exp += 2;
    }
    if digits.is_multiple_of(10) && digits != 0 {
        digits /= 10;
        exp += 1;
    }
    Decimal { digits, exp }
}

/// `v` if it is a decimal of at most four places and fifteen digits in
/// all, as prices and rates are. Each such decimal reads as a double of
/// its own, so it is that double's shortest text without a search; none
/// is halfway between two doubles, which takes 54 bits.
fn few_places_f64(v: f64) -> Option<Decimal> {
    let scaled = v * 1e4;
    if scaled >= 1e15 {
        return None;
    }
    let n = (scaled + 0.5) as u64;
    // The quotient of two exact doubles is the one nearest `n / 10^4`.
    (n as f64 / 1e4 == v).then(|| places(n, 4))
}

/// [`few_places_f64`] for `real`: six digits, four places of them below 100 and else two.
fn few_places_f32(v: f32) -> Option<Decimal> {
    let (scale, after) = if v < 1e2 { (1e4, 4) } else { (1e2, 2) };
    let scaled = v * scale;
    if scaled >= 1e6 {
        return None;
    }
    let n = (scaled + 0.5) as u32;
    (n as f32 / scale == v).then(|| places(n.into(), after))
}

/// `n / 10^places` without the zeros its digits end in.
fn places(n: u64, places: i32) -> Decimal {
    let mut d = strip(n);
    d.exp -= places;
    d
}

/// The shortest digits of a finite positive `double precision`.
pub fn shortest_f64(v: f64) -> Decimal {
    // An integer below 2^53 is its own shortest form.
    if v < 9_007_199_254_740_992.0 && (v as u64) as f64 == v {
        return strip(v as u64);
    }
    few_places_f64(v).unwrap_or_else(|| search_f64(v))
}

fn search_f64(v: f64) -> Decimal {
    let bits = v.to_bits();
    let (frac, e) = (bits & ((1 << 52) - 1), (bits >> 52) as i32 & 0x7ff);
    match e {
        0 => shortest(frac, -1074, false),
        _ => shortest(frac | (1 << 52), e - 1075, frac == 0 && e > 1),
    }
}

/// The shortest digits of a finite positive `real`.
pub fn shortest_f32(v: f32) -> Decimal {
    if v < 16_777_216.0 && (v as u32) as f32 == v {
        return strip(v as u64);
    }
    few_places_f32(v).unwrap_or_else(|| search_f32(v))
}

fn search_f32(v: f32) -> Decimal {
    let bits = v.to_bits();
    let (m, e, uneven) = parts_f32(bits);
    shortest_small(m, e, uneven)
}

/// A `real` as `m * 2^e`, and whether its lower neighbour is half as far away.
fn parts_f32(bits: u32) -> (u32, i32, bool) {
    let (frac, e) = (bits & ((1 << 23) - 1), (bits >> 23) as i32 & 0xff);
    match e {
        0 => (frac, -149, false),
        _ => (frac | (1 << 23), e - 150, frac == 0 && e > 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn same(a: Option<Decimal>, b: &Decimal, v: f64) -> bool {
        a.is_some_and(|a| {
            assert_eq!((a.digits, a.exp), (b.digits, b.exp), "{v:e}");
            true
        })
    }

    /// The shortcut for decimals of few places finds what the search does,
    /// and takes no neighbour of such a decimal for one.
    #[test]
    fn few_places_agree_with_the_search() {
        let mut x = 0x0DDB_1A5E_5BAD_5EEDu64;
        let (mut wide, mut narrow) = (0, 0);
        for i in 0..200_000u64 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let v = (x >> (13 + i % 50)) as f64 / [1e1, 1e2, 1e3, 1e4, 1e5][(i % 5) as usize];
            for v in [v, f64::from_bits(v.to_bits() + 1)] {
                if v > 0.0 && v.fract() != 0.0 {
                    wide += u32::from(same(few_places_f64(v), &search_f64(v), v));
                }
            }
            let v = (x >> (40 + i % 24)) as f32 / [1e1, 1e2, 1e3, 1e4, 1e5][(i % 5) as usize];
            for v in [v, f32::from_bits(v.to_bits() + 1)] {
                if v > 0.0 && v.fract() != 0.0 {
                    narrow += u32::from(same(few_places_f32(v), &search_f32(v), v.into()));
                }
            }
        }
        assert!(wide > 50_000 && narrow > 20_000, "{wide} {narrow}");
    }

    fn small_is_as_large(bits: u32) {
        let (m, e, uneven) = parts_f32(bits);
        let (a, b) = (shortest_small(m, e, uneven), shortest(m.into(), e, uneven));
        assert_eq!(a, b, "{:e}", f32::from_bits(bits));
    }

    /// Every exponent, with the fractions near both ends and others spread between them.
    #[test]
    fn a_real_has_the_digits_that_the_wide_search_finds() {
        for e in 0..255u32 {
            for i in 0..600u32 {
                let spread = i.wrapping_mul(0x9E37_79B1).wrapping_add(e) >> 9;
                for frac in [i, (1 << 23) - 1 - i, spread] {
                    if (e, frac) != (0, 0) {
                        small_is_as_large(e << 23 | frac);
                    }
                }
            }
        }
    }

    /// All there are: under a minute, optimised.
    #[test]
    #[ignore = "many minutes unless optimised"]
    fn every_real_has_the_digits_that_the_wide_search_finds() {
        (1..255 << 23).for_each(small_is_as_large);
    }
}
