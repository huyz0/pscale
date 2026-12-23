//! Postgres 17's input and output functions for the executed types
//! (`int4in`, `float8in`, `float8out`, `boolin`, `date_in`, ...), with
//! `DateStyle = ISO` and `extra_float_digits = 1`, the defaults.

use crate::error::{ExecError, Result, SqlState};
use crate::types::TypeKind;

pub use super::float::{format_float4, format_float8, parse_float4, parse_float8};

pub(super) fn invalid(kind: TypeKind, s: &str) -> ExecError {
    ExecError::new(
        SqlState::InvalidTextRepresentation,
        format!("invalid input syntax for type {}: \"{s}\"", kind.name()),
    )
}

fn out_of_range(kind: TypeKind, s: &str) -> ExecError {
    ExecError::new(
        SqlState::NumericValueOutOfRange,
        format!("value \"{s}\" is out of range for type {}", kind.name()),
    )
}

/// The value of up to 18 digits behind at most a `-`, as most integers are written.
#[inline]
pub(crate) fn plain_int(b: &[u8]) -> Option<i64> {
    let (negative, digits) = match b {
        [b'-', rest @ ..] => (true, rest),
        _ => (false, b),
    };
    if digits.is_empty() || digits.len() > 18 {
        return None;
    }
    let (mut v, mut other) = (0i64, false);
    for c in digits {
        let d = c.wrapping_sub(b'0');
        other |= d > 9;
        // It can only wrap where a byte is no digit.
        v = v.wrapping_mul(10).wrapping_add(i64::from(d));
    }
    (!other).then_some(if negative { -v } else { v })
}

/// `int2in`, `int4in`, `int8in` (`pg_strtoint*_safe`): whitespace around,
/// a sign, decimal or `0x`/`0o`/`0b` digits, single `_` between digits.
pub fn parse_int(s: &str, kind: TypeKind) -> Result<i64> {
    let (min, max) = match kind {
        TypeKind::Int2 => (i64::from(i16::MIN), i64::from(i16::MAX)),
        TypeKind::Int4 => (i64::from(i32::MIN), i64::from(i32::MAX)),
        _ => (i64::MIN, i64::MAX),
    };
    if let Some(v) = plain_int(s.as_bytes()).filter(|v| (min..=max).contains(v)) {
        return Ok(v);
    }
    // A port of `pg_strtoint*_safe` (numutils.c): digits are accumulated
    // before trailing characters are looked at, so "79752.1" as smallint
    // is out of range, not a syntax error, as in Postgres.
    let b = s.as_bytes();
    let space = |c: u8| matches!(c, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r');
    let mut i = 0;
    while i < b.len() && space(b[i]) {
        i += 1;
    }
    let mut neg = false;
    match b.get(i) {
        Some(b'-') => {
            neg = true;
            i += 1;
        }
        Some(b'+') => i += 1,
        _ => {}
    }
    let radix: u32 = match (b.get(i), b.get(i + 1).map(u8::to_ascii_lowercase)) {
        (Some(b'0'), Some(b'x')) => 16,
        (Some(b'0'), Some(b'o')) => 8,
        (Some(b'0'), Some(b'b')) => 2,
        _ => 10,
    };
    if radix != 10 {
        i += 2;
    }
    // The magnitude of the most negative value: the accumulator's bound.
    let limit = min.unsigned_abs();
    let first = i;
    let mut acc: u64 = 0;
    while let Some(&c) = b.get(i) {
        if let Some(d) = char::from(c).to_digit(radix) {
            if acc > limit / u64::from(radix) {
                return Err(out_of_range(kind, s));
            }
            acc = acc * u64::from(radix) + u64::from(d);
            i += 1;
        } else if c == b'_' {
            if radix == 10 && i == first {
                return Err(invalid(kind, s));
            }
            i += 1;
            if !b.get(i).is_some_and(|&n| char::from(n).is_digit(radix)) {
                return Err(invalid(kind, s));
            }
        } else {
            break;
        }
    }
    if i == first {
        return Err(invalid(kind, s));
    }
    while i < b.len() && space(b[i]) {
        i += 1;
    }
    if i != b.len() {
        return Err(invalid(kind, s));
    }
    let v = if neg {
        -i128::from(acc)
    } else {
        i128::from(acc)
    };
    if v < i128::from(min) || v > i128::from(max) {
        return Err(out_of_range(kind, s));
    }
    Ok(v as i64)
}

/// `boolin`: `t`, `true`, `y`, `yes`, `on`, `1` and their opposites, any
/// unique prefix, any case, whitespace around.
pub fn parse_bool(s: &str) -> Result<bool> {
    bool_word(s.trim_matches(|c: char| c.is_ascii_whitespace()))
        .ok_or_else(|| invalid(TypeKind::Bool, s))
}

/// The same without whitespace (Postgres's `parse_bool`).
pub(crate) fn bool_word(s: &str) -> Option<bool> {
    let t = s.as_bytes();
    let prefix_of = |word: &str, min: usize| {
        let word = word.as_bytes().get(..t.len());
        t.len() >= min && word.is_some_and(|w| w.eq_ignore_ascii_case(t))
    };
    match t.first().map(u8::to_ascii_lowercase) {
        Some(b't') if prefix_of("true", 1) => Some(true),
        Some(b'f') if prefix_of("false", 1) => Some(false),
        Some(b'y') if prefix_of("yes", 1) => Some(true),
        Some(b'n') if prefix_of("no", 1) => Some(false),
        Some(b'o') if prefix_of("on", 2) => Some(true),
        Some(b'o') if prefix_of("off", 2) => Some(false),
        Some(b'1') if t.len() == 1 => Some(true),
        Some(b'0') if t.len() == 1 => Some(false),
        _ => None,
    }
}

/// `boolout`.
pub fn format_bool(v: bool) -> &'static str {
    if v { "t" } else { "f" }
}

/// The two digits of each number below 100.
pub(crate) const PAIRS: [[u8; 2]; 100] = {
    let mut t = [[0; 2]; 100];
    let mut i = 0;
    while i < 100 {
        t[i] = [b'0' + i as u8 / 10, b'0' + i as u8 % 10];
        i += 1;
    }
    t
};

/// `v` in decimal, as `int8out` writes it, at the end of `buf`.
#[inline]
fn int_digits(v: i64, buf: &mut [u8; 20]) -> &[u8] {
    let mut i = buf.len();
    let mut m = v.unsigned_abs();
    while m >= 10 {
        i -= 2;
        buf[i..i + 2].copy_from_slice(&PAIRS[(m % 100) as usize]);
        m /= 100;
    }
    // One digit is left, unless they came out even.
    if m > 0 || i == buf.len() {
        i -= 1;
        buf[i] = b'0' + m as u8;
    }
    if v < 0 {
        i -= 1;
        buf[i] = b'-';
    }
    &buf[i..]
}

/// The same as a string.
#[inline]
pub(crate) fn int_text(v: i64, buf: &mut [u8; 20]) -> &str {
    std::str::from_utf8(int_digits(v, buf)).unwrap_or_default()
}

/// Appends `v` in decimal.
#[inline]
pub(crate) fn push_int(out: &mut Vec<u8>, v: i64) {
    out.extend_from_slice(int_digits(v, &mut [0; 20]));
}
