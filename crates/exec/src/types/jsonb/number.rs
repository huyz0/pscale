//! Numbers in `jsonb`: as small as their digits allow.
//!
//! An integer is its two's complement bytes, little-endian, without those
//! that only repeat the sign: 0 has none, 5 has one. A decimal has its scale
//! (`u16`) before those of its digits. What does not fit in the 38 digits of
//! [`Numeric`] is its scale, how many zeros end its digits (`u32`), and the
//! digits before those as text, behind a `-` if it is negative: `1e300`
//! takes seven bytes.

use std::borrow::Cow;
use std::cmp::Ordering;

use super::Tag;
use crate::error::{ExecError, Result, SqlState};
use crate::scalar::numeric;
use crate::scalar::text::push_int;
use crate::types::Numeric;
use crate::types::packed::le;

/// `NUMERIC_DSCALE_MAX`: digits after the point.
const MAX_SCALE: i64 = 16_383;
/// Digits before it.
const MAX_DIGITS: i64 = 131_072;

/// A number of a document.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Number<'a> {
    /// One that `numeric` holds.
    Small(Numeric),
    /// Any other.
    Big(Big<'a>),
}

/// A number of any size: `digits`, which neither begin nor end with a zero,
/// and `zeros` more, the last `scale` of them all after the point.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Big<'a> {
    scale: u16,
    zeros: u32,
    negative: bool,
    digits: &'a [u8],
}

impl<'a> Big<'a> {
    fn new(b: &'a [u8]) -> Option<Big<'a>> {
        let (scale, b) = b.split_first_chunk::<2>()?;
        let (zeros, b) = b.split_first_chunk::<4>()?;
        let digits = b.strip_prefix(b"-");
        Some(Big {
            scale: u16::from_le_bytes(*scale),
            zeros: u32::from_le_bytes(*zeros),
            negative: digits.is_some(),
            digits: digits.unwrap_or(b),
        })
    }

    /// How many digits stand before the point; negative for zeros right
    /// behind it.
    fn point(self) -> i64 {
        self.digits.len() as i64 + i64::from(self.zeros) - i64::from(self.scale)
    }

    fn print(self, out: &mut Vec<u8>) {
        let zeros = |n: i64| std::iter::repeat_n(b'0', n.max(0) as usize);
        let (point, scale) = (self.point(), i64::from(self.scale));
        if self.negative {
            out.push(b'-');
        }
        let (int, frac) = self
            .digits
            .split_at(self.digits.len().min(point.max(0) as usize));
        out.extend_from_slice(int);
        out.extend(zeros(point.max(1) - int.len() as i64));
        if scale > 0 {
            out.push(b'.');
            let before = (-point).clamp(0, scale);
            out.extend(zeros(before));
            out.extend_from_slice(frac);
            out.extend(zeros(scale - before - frac.len() as i64));
        }
    }

    /// The value, if `numeric` has as many digits, with no zeros behind it.
    fn small(self) -> Option<Numeric> {
        let zeros = i64::from(self.zeros) - i64::from(self.scale);
        if self.digits.len() as i64 + zeros.max(0) > 38 {
            return None;
        }
        let v = digits_value(self.digits) * 10i128.pow(zeros.max(0) as u32);
        Some(Numeric {
            mantissa: if self.negative { -v } else { v },
            scale: (-zeros).max(0) as u16,
        })
    }
}

/// The integer that at most 38 digits are.
fn digits_value(digits: &[u8]) -> i128 {
    let digit = |v: i128, c: &u8| 10 * v + i128::from(c - b'0');
    digits.iter().fold(0, digit)
}

/// The bytes that say all of `v`.
#[inline]
fn int_bytes(v: i128) -> usize {
    // One bit more than the magnitude's, for the sign; none at all for 0.
    let bits = 128 - (v ^ (v >> 127)).leading_zeros() as usize;
    if v == 0 { 0 } else { bits / 8 + 1 }
}

/// The integer whose bytes are `b`, at most 8. Most have one to three.
#[inline]
fn word(b: &[u8]) -> i64 {
    let mut v = match b.last() {
        Some(last) if last >> 7 == 1 => -1,
        _ => 0,
    };
    for b in b.iter().rev() {
        v = v << 8 | i64::from(*b);
    }
    v
}

/// The integer whose bytes are `b`, at most 16.
#[inline]
fn int(b: &[u8]) -> i128 {
    if b.len() <= 8 {
        return word(b).into();
    }
    let mut w = [(b[b.len() - 1] as i8 >> 7) as u8; 16];
    w[..b.len()].copy_from_slice(b);
    i128::from_le_bytes(w)
}

/// Appends a number of at most 38 digits, and says what it is.
#[inline]
pub(crate) fn pack(n: Numeric, out: &mut Vec<u8>) -> Tag {
    debug_assert!(!n.is_special() && n.mantissa.unsigned_abs() < 10u128.pow(38));
    let tag = match n.scale {
        0 => Tag::Int,
        s => {
            out.extend_from_slice(&s.to_le_bytes());
            Tag::Decimal
        }
    };
    out.extend_from_slice(&n.mantissa.to_le_bytes()[..int_bytes(n.mantissa)]);
    tag
}

/// What [`pack`] appends for a number, without an allocation.
pub(super) fn packed(n: Numeric, to: &mut [u8; 18]) -> &[u8] {
    let from = if n.scale == 0 { 0 } else { 2 };
    to[..from].copy_from_slice(&n.scale.to_le_bytes()[..from]);
    let len = from + int_bytes(n.mantissa);
    to[from..len].copy_from_slice(&n.mantissa.to_le_bytes()[..len - from]);
    &to[..len]
}

/// Whether `b` is a number as this module writes one with this tag.
pub(super) fn is_whole(tag: Tag, b: &[u8]) -> bool {
    let short = |b: &[u8]| b.len() <= 16 && int(b) != i128::MIN;
    match tag {
        Tag::Int => short(b),
        Tag::Decimal => b
            .split_first_chunk::<2>()
            .is_some_and(|(s, b)| i64::from(u16::from_le_bytes(*s)) <= MAX_SCALE && short(b)),
        _ => Big::new(b).is_some_and(|b| {
            let ends = [b.digits.first(), b.digits.last()];
            i64::from(b.scale) <= MAX_SCALE
                && b.point() <= MAX_DIGITS
                && ends.iter().all(|c| c.is_some_and(|c| *c != b'0'))
                && b.digits.iter().all(u8::is_ascii_digit)
        }),
    }
}

/// `22003`
#[cold]
pub(crate) fn overflow() -> ExecError {
    ExecError::new(
        SqlState::NumericValueOutOfRange,
        "value overflows numeric format",
    )
}

/// Appends the number that `s` writes in JSON's syntax, which it is known to
/// be in.
#[inline]
pub(crate) fn read(s: &[u8], out: &mut Vec<u8>) -> Result<Tag> {
    // Up to 18 digits without an exponent fit in 64 bits.
    if s.len() <= 18 {
        let (negative, digits) = match s {
            [b'-', rest @ ..] => (true, rest),
            _ => (false, s),
        };
        let (mut v, mut point) = (0i64, None);
        for (i, &c) in digits.iter().enumerate() {
            match c {
                b'0'..=b'9' => v = 10 * v + i64::from(c - b'0'),
                b'.' => point = Some(i),
                _ => return read_any(s, out),
            }
        }
        let n = Numeric {
            mantissa: i128::from(if negative { -v } else { v }),
            scale: point.map_or(0, |p| (digits.len() - 1 - p) as u16),
        };
        return Ok(pack(n, out));
    }
    read_any(s, out)
}

/// What `numeric_in` reads as a decimal number, as [`read`] does.
pub(crate) fn normal_text(text: &[u8]) -> Option<Vec<u8>> {
    let text = text.trim_ascii();
    let (sign, digits) = match text {
        [b'-', rest @ ..] => ("-", rest),
        [b'+', rest @ ..] => ("", rest),
        _ => ("", text),
    };
    let plain = |c: &u8| matches!(c, b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-' | b'_');
    if !digits.iter().all(plain) {
        return None;
    }
    let digits = digits.iter().filter(|c| **c != b'_');
    Some(sign.bytes().chain(digits.copied()).collect())
}

#[inline(never)]
fn read_any(s: &[u8], out: &mut Vec<u8>) -> Result<Tag> {
    let s = std::str::from_utf8(s).unwrap_or_default();
    let negative = s.starts_with('-');
    let body = s.trim_start_matches('-');
    let (mantissa, exponent) = body.split_once(['e', 'E']).unwrap_or((body, "0"));
    let (int, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    // An exponent of more digits than an `i32` has is refused by
    // `numeric_in` before it looks at the others.
    let exponent: i64 = exponent.parse::<i32>().map_err(|_| overflow())?.into();
    if exponent.abs() > i64::from(i32::MAX / 2) {
        return Err(overflow());
    }
    // The digits, and how many of them stand before the point.
    let digits: String = [int, frac].concat();
    let before = int.len() as i64 + exponent;
    let zeros = digits.bytes().take_while(|b| *b == b'0').count();
    let scale = (frac.len() as i64 - exponent).max(0);
    if scale > MAX_SCALE {
        return Err(overflow());
    }
    let digits = &digits[zeros..];
    let before = before - zeros as i64;
    if !digits.is_empty() && before > MAX_DIGITS {
        return Err(overflow());
    }
    let all = before + scale;
    if digits.is_empty() || all <= 38 {
        // The zeros an exponent adds, before or behind the point.
        let zeros = (all - digits.len() as i64).max(0) as u32;
        let v = match digits.is_empty() {
            true => 0,
            false => digits_value(digits.as_bytes()) * 10i128.pow(zeros),
        };
        let n = Numeric {
            mantissa: if negative { -v } else { v },
            scale: scale as u16,
        };
        return Ok(pack(n, out));
    }
    let shown = digits.trim_end_matches('0');
    let zeros = (all - shown.len() as i64) as u32;
    out.extend_from_slice(&(scale as u16).to_le_bytes());
    out.extend_from_slice(&zeros.to_le_bytes());
    if negative {
        out.push(b'-');
    }
    out.extend_from_slice(shown.as_bytes());
    Ok(Tag::Big)
}

impl<'a> Number<'a> {
    #[inline]
    pub(crate) fn unpack(tag: Tag, b: &'a [u8]) -> Number<'a> {
        let (scale, digits) = match tag {
            Tag::Int => (0, b),
            Tag::Decimal => (u16::from_le_bytes(le(b)), &b[2..]),
            _ => return Number::Big(Big::new(b).expect("a whole number")),
        };
        Number::Small(Numeric {
            mantissa: int(digits),
            scale,
        })
    }

    /// The value, or `22003` if it has more digits than `numeric` holds.
    pub(crate) fn numeric(self) -> Result<Numeric> {
        match self {
            Number::Small(n) => Ok(n),
            Number::Big(b) => {
                let n = b.small().ok_or_else(numeric::overflow)?;
                numeric::rescale(n, b.scale)
            }
        }
    }

    /// The number without zeros behind its last digit after the point, if
    /// `numeric` holds that.
    pub(crate) fn normal(self) -> Option<Numeric> {
        match self {
            Number::Small(n) => Some(numeric::normalize(n)),
            Number::Big(b) => b.small(),
        }
    }

    /// Appends the number as text.
    #[inline]
    pub(crate) fn print(self, out: &mut Vec<u8>) {
        match self {
            Number::Small(Numeric { mantissa, scale: 0 })
                if let Ok(v) = i64::try_from(mantissa) =>
            {
                push_int(out, v);
            }
            Number::Small(n)
                if n.scale <= 18
                    && let Ok(v) = i64::try_from(n.mantissa.unsigned_abs()) =>
            {
                let one = 10i64.pow(n.scale.into());
                if n.mantissa < 0 {
                    out.push(b'-');
                }
                push_int(out, v / one);
                // The digit in front of the others, which keeps their zeros, becomes the point.
                let point = out.len();
                push_int(out, v % one + one);
                out[point] = b'.';
            }
            Number::Small(n) => {
                use std::io::Write;
                let _ = write!(out, "{n}");
            }
            Number::Big(b) => b.print(out),
        }
    }

    /// The most bytes it prints as.
    #[inline]
    pub(crate) fn printed(self) -> usize {
        match self {
            Number::Small(n) => 42 + usize::from(n.scale),
            Number::Big(b) => 3 + b.point().max(1) as usize + usize::from(b.scale),
        }
    }

    #[inline]
    pub(crate) fn is_negative(self) -> bool {
        match self {
            Number::Small(n) => n.mantissa < 0,
            Number::Big(b) => b.negative,
        }
    }

    /// It rounded to an integer, if 64 bits hold that.
    pub(crate) fn to_i64(self) -> Option<i64> {
        match self {
            Number::Small(n) if n.scale <= 38 => {
                let n = numeric::rescale(n, 0).ok()?;
                i64::try_from(n.mantissa).ok()
            }
            // Of a longer number either too much stands before the point, or
            // the digits behind it only round.
            n => match n.decimal() {
                d if d.point > 20 => None,
                d if d.point < 0 => Some(0),
                d => Number::Small(d.leading()).to_i64(),
            },
        }
    }

    /// It without what is behind the point, if 64 bits hold that.
    pub(crate) fn trunc(self) -> Option<i64> {
        let cut = |n: Numeric| {
            let one = numeric::pow10(n.scale.into()).unwrap_or(i128::MAX);
            i64::try_from(n.mantissa / one).ok()
        };
        match self {
            Number::Small(n) => cut(n),
            n => match n.decimal() {
                d if d.point > 20 => None,
                d if d.point < 0 => Some(0),
                d => cut(d.leading()),
            },
        }
    }

    /// Its digits.
    pub(crate) fn decimal(self) -> Decimal<'a> {
        match self {
            Number::Big(b) => Decimal {
                sign: if b.negative { -1 } else { 1 },
                point: b.point() as i32,
                digits: Cow::Borrowed(b.digits),
            },
            Number::Small(n) => {
                let digits = n.mantissa.unsigned_abs().to_string().into_bytes();
                let point = digits.len() as i32 - i32::from(n.scale);
                let zeros = digits.iter().rev().take_while(|c| **c == b'0').count();
                let kept = digits.len() - zeros;
                Decimal {
                    sign: n.mantissa.signum() as i8,
                    point: if kept == 0 { 0 } else { point },
                    digits: Cow::Owned(digits[..kept].to_vec()),
                }
            }
        }
    }
}

/// The digits as an integer and the scale of a number that takes at most 8
/// bytes, as most do.
#[inline]
pub(crate) fn short(tag: Tag, b: &[u8]) -> Option<(i64, u16)> {
    let (scale, digits) = match tag {
        Tag::Int => (0, b),
        Tag::Decimal => (u16::from_le_bytes(le(b)), &b[2..]),
        _ => return None,
    };
    (digits.len() <= 8).then(|| (word(digits), scale))
}

/// [`order`] of two such numbers, if their scales are near.
#[inline]
pub(crate) fn short_order(a: (i64, u16), b: (i64, u16)) -> Option<Ordering> {
    if a.1 == b.1 {
        return Some(a.0.cmp(&b.0));
    }
    let at = |(n, scale): (i64, u16), other: u16| {
        let more = TENS.get(usize::from(other.saturating_sub(scale)))?;
        Some(i128::from(n) * i128::from(*more))
    };
    Some(at(a, b.1)?.cmp(&at(b, a.1)?))
}

/// The powers of ten that fit.
const TENS: [i64; 19] = {
    let mut tens = [1; 19];
    let mut i = 1;
    while i < 19 {
        tens[i] = tens[i - 1] * 10;
        i += 1;
    }
    tens
};

/// `numeric_cmp`.
#[inline]
pub(crate) fn order(a: Number<'_>, b: Number<'_>) -> Ordering {
    match (a, b) {
        (Number::Small(a), Number::Small(b)) if a.scale == b.scale => a.mantissa.cmp(&b.mantissa),
        (Number::Small(a), Number::Small(b)) => numeric::cmp(a, b),
        _ => a.decimal().order(&b.decimal()),
    }
}

/// A number as `0.digits` times ten to the power `point`; two that are equal
/// have equal parts. Zero has no digits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decimal<'a> {
    /// -1, 0 or 1.
    pub sign: i8,
    /// How many digits stand before the point, or minus the zeros behind it.
    pub point: i32,
    /// The digits as text, without a zero at either end.
    pub digits: Cow<'a, [u8]>,
}

impl Decimal<'_> {
    /// The number without the digits past the 38 first, of one with
    /// between none and 20 before the point.
    pub(crate) fn leading(&self) -> Numeric {
        let kept = self.digits.len().min(38);
        let v = digits_value(&self.digits[..kept]);
        let v = v * 10i128.pow((self.point - kept as i32).max(0) as u32);
        Numeric {
            mantissa: if self.sign < 0 { -v } else { v },
            scale: (kept as i32 - self.point).max(0) as u16,
        }
    }

    fn order(&self, other: &Decimal<'_>) -> Ordering {
        let size = (self.point.cmp(&other.point)).then_with(|| self.digits.cmp(&other.digits));
        let size = if self.sign < 0 { size.reverse() } else { size };
        self.sign.cmp(&other.sign).then(size)
    }
}
