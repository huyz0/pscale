//! `float4out` and `float8out`: a float's shortest text that reads back
//! exactly, digit for digit as Postgres 17 prints it with its default
//! `extra_float_digits = 1`. Fixed point where the first digit stands for
//! `10^-4` up to `10^5` (`real`) or `10^14` (`double precision`), else
//! `d.ddde+XX`; `NaN`, `Infinity`, `-Infinity` and `-0`.

mod ryu;

use ryu::{Decimal, shortest_f32, shortest_f64};

/// Room for a float's text. The longest has 24 bytes, a sign, 17 digits, a point and `e-324` or
/// `-0.0001` and 16 more digits; the rest is for copies of one length.
pub const FLOAT_LEN: usize = 40;

/// Text built in place, for one float.
struct Text<'a> {
    buf: &'a mut [u8; FLOAT_LEN],
    len: usize,
}

impl<'a> Text<'a> {
    fn put(&mut self, s: &[u8]) {
        self.buf[self.len..self.len + s.len()].copy_from_slice(s);
        self.len += s.len();
    }

    fn done(self) -> &'a [u8] {
        &self.buf[..self.len]
    }
}

impl std::fmt::Write for Text<'_> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.put(s.as_bytes());
        Ok(())
    }
}

/// `float8out` with `extra_float_digits = 1`: the shortest digits that
/// read back exactly, in `%g`'s shape with 15 as the switch to exponents.
/// The text is ASCII.
pub fn float8_out(v: f64, buf: &mut [u8; FLOAT_LEN]) -> &[u8] {
    if !v.is_finite() || v == 0.0 {
        return special(v);
    }
    layout(v < 0.0, shortest_f64(v.abs()), 15, buf)
}

/// `float4out`: as [`float8_out`], with 6 as the switch to exponents.
pub fn float4_out(v: f32, buf: &mut [u8; FLOAT_LEN]) -> &[u8] {
    if !v.is_finite() || v == 0.0 {
        return special(v.into());
    }
    layout(v < 0.0, shortest_f32(v.abs()), 6, buf)
}

/// [`float4_out`] from the start of `buf`: the length of the text.
#[inline]
pub fn float4_into(v: f32, buf: &mut [u8; FLOAT_LEN]) -> usize {
    if !v.is_finite() || v == 0.0 {
        let text = special(v.into());
        buf[..text.len()].copy_from_slice(text);
        return text.len();
    }
    layout(v < 0.0, shortest_f32(v.abs()), 6, buf).len()
}

/// `float8out` with `extra_float_digits` of 0 or less, `%.*g`: rounded to
/// `digits` significant digits (at least one), zeros at the end dropped.
/// `real` prints the same way from its value as a double.
pub fn rounded_out(v: f64, digits: usize, buf: &mut [u8; FLOAT_LEN]) -> &[u8] {
    if !v.is_finite() || v == 0.0 {
        return special(v);
    }
    let digits = digits.clamp(1, 17);
    layout(v < 0.0, significant(v.abs(), digits), digits as i32, buf)
}

/// A finite `v` rounded to `digits` significant digits, at least one and at most 17: an integer
/// that no zero ends, but 0, and the power of ten it is to be multiplied by.
pub fn rounded(v: f64, digits: usize) -> (i64, i32) {
    if v == 0.0 || !v.is_finite() {
        return (0, 0);
    }
    let d = significant(v.abs(), digits.clamp(1, 17));
    let n = d.digits as i64;
    (if v < 0.0 { -n } else { n }, d.exp)
}

/// `v`, finite and above 0, rounded to `digits` digits.
fn significant(v: f64, digits: usize) -> Decimal {
    use std::fmt::Write;
    // Any 15 digits survive the way to a double and back, but near 0, so the only ones that read
    // as `v` are what it rounds to. For a `real` it is 6.
    if digits == 15 && v >= 1e-290 {
        let shortest = shortest_f64(v);
        if shortest.digits < 10u64.pow(15) {
            return shortest;
        }
    } else if digits == 6 && v >= 1e-30 && f64::from(v as f32) == v {
        let shortest = shortest_f32(v as f32);
        if shortest.digits < 10u64.pow(6) {
            return shortest;
        }
    }
    // Rust's `{:.Ne}` rounds the exact value: "1.2345e-7".
    let buf = &mut [0; FLOAT_LEN];
    let mut e = Text { buf, len: 0 };
    let _ = write!(e, "{:.*e}", digits - 1, v);
    let text = std::str::from_utf8(e.done()).unwrap_or("0");
    let (mantissa, exp) = text.split_once('e').unwrap_or((text, "0"));
    let all = mantissa.bytes().filter(u8::is_ascii_digit);
    let n = all.fold(0u64, |n, b| n * 10 + u64::from(b - b'0'));
    let mut d = ryu::strip(n);
    d.exp += exp.parse::<i32>().unwrap_or(0) - (digits as i32 - 1);
    d
}

fn special(v: f64) -> &'static [u8] {
    match v {
        _ if v.is_nan() => b"NaN",
        _ if v == 0.0 && v.is_sign_negative() => b"-0",
        _ if v == 0.0 => b"0",
        _ if v > 0.0 => b"Infinity",
        _ => b"-Infinity",
    }
}

/// The two digits of each number below 100.
const PAIRS: [[u8; 2]; 100] = {
    let mut t = [[0; 2]; 100];
    let mut i = 0;
    while i < 100 {
        t[i] = [b'0' + (i / 10) as u8, b'0' + (i % 10) as u8];
        i += 1;
    }
    t
};

/// Writes the digits of `v`, which end at `end`; returns where they start.
fn write_digits(v: u64, buf: &mut [u8], end: usize) -> usize {
    let mut at = end;
    let mut pair = |at: &mut usize, p: u32| {
        *at -= 2;
        buf[*at..*at + 2].copy_from_slice(&PAIRS[p as usize % 100]);
    };
    // Eight digits at a time, so the divisions are of 32 bits.
    let mut high = v;
    while high >= 100_000_000 {
        let low = (high % 100_000_000) as u32;
        high /= 100_000_000;
        let (a, b) = (low / 10_000, low % 10_000);
        pair(&mut at, b % 100);
        pair(&mut at, b / 100);
        pair(&mut at, a % 100);
        pair(&mut at, a / 100);
    }
    let mut rest = high as u32;
    while rest >= 100 {
        pair(&mut at, rest % 100);
        rest /= 100;
    }
    pair(&mut at, rest);
    at + usize::from(rest < 10)
}

/// The most digits a float's text has.
const DIGITS: usize = 17;

/// Copies [`DIGITS`] bytes from `from` on to `to` on: a length that is known takes two moves, and
/// what comes after the digits is written over or not part of the text.
fn copy(out: &mut [u8], to: usize, digits: &[u8], from: usize) {
    out[to..to + DIGITS].copy_from_slice(&digits[from..from + DIGITS]);
}

/// Writes `d`, in fixed point where its first digit stands for `10^-4`
/// up to below `10^exponent_from`.
fn layout(neg: bool, d: Decimal, exponent_from: i32, buf: &mut [u8; FLOAT_LEN]) -> &[u8] {
    // The digits are written once, before zeros in a scratch buffer, then
    // copied with the point between them.
    const END: usize = 24;
    let mut right = [b'0'; END + DIGITS];
    let at = write_digits(d.digits, &mut right, END);
    let n = END - at;
    let exp = d.exp + n as i32 - 1;
    let start = usize::from(neg);
    buf[0] = b'-';
    let out = &mut buf[start..];
    let len = if !(-4..exponent_from).contains(&exp) {
        out[0] = right[at];
        out[1] = b'.';
        copy(out, 2, &right, at + 1);
        let e_at = if n > 1 { n + 1 } else { 1 };
        out[e_at] = b'e';
        out[e_at + 1] = if exp < 0 { b'-' } else { b'+' };
        let e = exp.unsigned_abs() as usize;
        let mut p = e_at + 2;
        if e >= 100 {
            out[p] = b'0' + (e / 100) as u8;
            p += 1;
        }
        out[p..p + 2].copy_from_slice(&PAIRS[e % 100]);
        p + 2
    } else if exp < 0 {
        let zeros = (-exp - 1) as usize;
        out[..6].copy_from_slice(b"0.0000");
        copy(out, 2 + zeros, &right, at);
        2 + zeros + n
    } else {
        copy(out, 0, &right, at);
        if d.exp >= 0 {
            n + d.exp as usize
        } else {
            let point = (exp + 1) as usize;
            out[point] = b'.';
            copy(out, point + 1, &right, at + point);
            n + 1
        }
    };
    &buf[..start + len]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(b: &[u8]) -> String {
        String::from_utf8(b.to_vec()).unwrap()
    }

    fn f(v: f64) -> String {
        text(float8_out(v, &mut [0; FLOAT_LEN]))
    }

    fn g(v: f32) -> String {
        text(float4_out(v, &mut [0; FLOAT_LEN]))
    }

    #[test]
    fn lays_out_as_float8out_does() {
        // Expected strings are Postgres 17's `SELECT x::float8` output.
        let cases = [
            (0.0, "0"),
            (-0.0, "-0"),
            (1.0, "1"),
            (-1.5, "-1.5"),
            (100.0, "100"),
            (0.1, "0.1"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (1.0 / 3.0, "0.3333333333333333"),
            (123_456_789_012_345.0, "123456789012345"),
            (1e15, "1e+15"),
            (1.5e300, "1.5e+300"),
            (-2.5e-300, "-2.5e-300"),
            (f64::MAX, "1.7976931348623157e+308"),
            (f64::MIN_POSITIVE, "2.2250738585072014e-308"),
            (5e-324, "5e-324"),
            (f64::NAN, "NaN"),
            (f64::INFINITY, "Infinity"),
            (f64::NEG_INFINITY, "-Infinity"),
        ];
        for (v, want) in cases {
            assert_eq!(f(v), want, "{v:e}");
        }
    }

    /// Against the digits that Rust's exact formatting rounds to.
    #[test]
    fn rounds_to_the_digits_of_the_exact_value() {
        let exact = |v: f64, digits: usize| {
            let text = format!("{:.*e}", digits - 1, v.abs());
            let (m, e) = text.split_once('e').unwrap();
            let d = ryu::strip(m.replace('.', "").parse().unwrap());
            let exp = d.exp + e.parse::<i32>().unwrap() - (digits as i32 - 1);
            let n = d.digits as i64;
            (if v < 0.0 { -n } else { n }, exp)
        };
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        for i in 0..200_000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let v = match i % 5 {
                0 => f64::from_bits(x),
                1 => f64::from(f32::from_bits(x as u32)),
                2 => (x % 1_000_000_007) as f64 / 100.0,
                3 => -((x % 100_003) as f64) / 97.0,
                _ => f64::from((x % 1_000_003) as f32 / 8.0),
            };
            if !v.is_finite() || v == 0.0 {
                continue;
            }
            for digits in [1, 5, 6, 7, 14, 15, 16, 17] {
                assert_eq!(rounded(v, digits), exact(v, digits), "{v:e} to {digits}");
            }
        }
        for v in [5e-324, f64::MAX, f64::MIN_POSITIVE, 1e-45, 1e-290, 9.995e-5] {
            for digits in [6, 15, 17] {
                assert_eq!(rounded(v, digits), exact(v, digits), "{v:e} to {digits}");
            }
        }
        for v in [0.0, -0.0, f64::NAN, f64::INFINITY] {
            assert_eq!(rounded(v, 15), (0, 0));
        }
    }

    #[test]
    fn lays_out_as_float4out_does() {
        // Expected strings are Postgres 17's `SELECT x::real` output.
        let cases = [
            (0.1, "0.1"),
            (100_000.0, "100000"),
            (1e6, "1e+06"),
            (123_456.7, "123456.7"),
            (16_777_216.0, "1.6777216e+07"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (f32::MAX, "3.4028235e+38"),
            (f32::MIN_POSITIVE, "1.1754944e-38"),
            (1e-45, "1e-45"),
            (-0.0, "-0"),
            (f32::NEG_INFINITY, "-Infinity"),
        ];
        for (v, want) in cases {
            assert_eq!(g(v), want, "{v:e}");
        }
    }

    /// Where Rust's shortest formatting prints other digits: a decimal on
    /// the midpoint between two floats, and two candidates equally near.
    #[test]
    fn midpoints_are_not_used_and_ties_go_to_even() {
        // 13213120000 is halfway to the float below.
        assert_eq!(g(f32::from_bits(0x5044_e40e)), "1.3213121e+10");
        assert_eq!(format!("{:e}", f32::from_bits(0x5044_e40e)), "1.321312e10");
        assert_eq!(g(8_388_609.0 / 4.0), "2.0971522e+06");
        assert_eq!(f(4_503_599_627_370_497.0 / 4.0), "1.1258999068426242e+15");
    }

    #[test]
    fn rounds_as_printf_does() {
        // Postgres 17 with `extra_float_digits` at 0, -9 and -15.
        let r = |v, n| text(rounded_out(v, n, &mut [0; FLOAT_LEN]));
        assert_eq!(r(0.1 + 0.2, 15), "0.3");
        assert_eq!(r(f64::from(431.7726f32), 6), "431.773");
        assert_eq!(r(1e15, 15), "1e+15");
        assert_eq!(r(123_456_789_012_345.6, 15), "123456789012346");
        assert_eq!(r(999_999.5, 6), "1e+06");
        assert_eq!(r(-0.000_123_456_7, 6), "-0.000123457");
        assert_eq!(r(0.000_099_999_99, 6), "0.0001");
        assert_eq!(r(2.5, 1), "2");
        assert_eq!(r(3.5, 0), "4");
        assert_eq!(r(-0.0, 6), "-0");
        assert_eq!(r(f64::NAN, 6), "NaN");
        assert_eq!(r(-f64::MAX, 17), "-1.7976931348623157e+308");
    }

    #[test]
    fn reads_back_to_the_same_double() {
        let mut x = 0x1234_5678_9abc_def0u64;
        for _ in 0..10_000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let v = f64::from_bits(x);
            if v.is_finite() {
                let s = f(v);
                assert_eq!(s.parse::<f64>().unwrap().to_bits(), v.to_bits(), "{s}");
            }
            let v = f32::from_bits((x >> 32) as u32);
            if v.is_finite() {
                let s = g(v);
                assert_eq!(s.parse::<f32>().unwrap().to_bits(), v.to_bits(), "{s}");
            }
        }
    }
}
