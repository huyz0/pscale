//! `numeric_in`: decimal syntax with an exponent, `NaN` and the
//! infinities, and Postgres 16+'s `0x`, `0o` and `0b` integers.

use super::numeric::{checked_scale, overflow, pow10};
use crate::error::{ExecError, Result, SqlState};
use crate::types::Numeric;

/// Postgres 16+'s non-decimal integer input (`set_var_from_non_decimal`):
/// `0x`, `0o` or `0b` and digits of that base, each `_` followed by a
/// digit. `None` without a prefix; `Some(None)` for bad syntax;
/// `Some(Some(Err))` past 38 digits.
fn non_decimal(body: &str) -> Option<Option<Result<i128>>> {
    let b = body.as_bytes();
    let radix = match (b.first(), b.get(1).map(u8::to_ascii_lowercase)) {
        (Some(b'0'), Some(b'x')) => 16,
        (Some(b'0'), Some(b'o')) => 8,
        (Some(b'0'), Some(b'b')) => 2,
        _ => return None,
    };
    let mut v: i128 = 0;
    let mut digits = 0;
    let mut i = 2;
    while i < b.len() {
        let c = b[i];
        if c == b'_' {
            if !b.get(i + 1).is_some_and(|&d| char::from(d).is_digit(radix)) {
                return Some(None);
            }
            i += 1;
            continue;
        }
        let Some(d) = char::from(c).to_digit(radix) else {
            return Some(None);
        };
        digits += 1;
        match v
            .checked_mul(i128::from(radix))
            .and_then(|x| x.checked_add(i128::from(d)))
        {
            Some(x) if x < 10i128.pow(38) => v = x,
            _ => return Some(Some(Err(overflow()))),
        }
        i += 1;
    }
    if digits == 0 {
        Some(None)
    } else {
        Some(Some(Ok(v)))
    }
}

/// The value of up to 18 digits with at most a `-` in front and a point between them, as most
/// numbers are written.
#[inline]
pub(crate) fn plain(b: &[u8]) -> Option<Numeric> {
    let (negative, digits) = match b {
        [b'-', rest @ ..] => (true, rest),
        _ => (false, b),
    };
    if digits.len() > 19 {
        return None;
    }
    let (mut v, mut count, mut point) = (0i64, 0, None);
    for &c in digits {
        match c {
            b'0'..=b'9' if count < 18 => {
                v = v * 10 + i64::from(c - b'0');
                count += 1;
            }
            b'.' if point.is_none() => point = Some(count),
            _ => return None,
        }
    }
    (count > 0).then(|| Numeric {
        mantissa: i128::from(if negative { -v } else { v }),
        scale: point.map_or(0, |p| count - p),
    })
}

/// Parses `numeric_in`'s decimal syntax: optional sign, digits with an
/// optional point, an optional exponent, surrounding whitespace.
pub fn parse(s: &str) -> Result<Numeric> {
    if let Some(n) = plain(s.as_bytes()) {
        return Ok(n);
    }
    let bad = || {
        ExecError::new(
            SqlState::InvalidTextRepresentation,
            format!("invalid input syntax for type numeric: \"{s}\""),
        )
    };
    let t = s.trim_matches(|c: char| c.is_ascii_whitespace());
    let (neg, body) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let is = |word: &str| body.eq_ignore_ascii_case(word);
    if t.len() == body.len() && is("nan") {
        return Ok(Numeric::NAN);
    }
    if is("infinity") || is("inf") {
        return Ok(if neg {
            Numeric::NEG_INFINITY
        } else {
            Numeric::INFINITY
        });
    }
    if let Some(v) = non_decimal(body) {
        let v = v.ok_or_else(bad)??;
        return Ok(Numeric {
            mantissa: if neg { -v } else { v },
            scale: 0,
        });
    }
    let (mant, exp) = match body.find(['e', 'E']) {
        Some(i) => {
            // Underscores between digits, as in the mantissa; an exponent
            // too large for any numeric saturates and overflows below.
            let t = &body[i + 1..];
            let (eneg, digits) = match t.as_bytes().first() {
                Some(b'-') => (true, &t[1..]),
                Some(b'+') => (false, &t[1..]),
                _ => (false, t),
            };
            let d = digits.as_bytes();
            let ok = !d.is_empty()
                && d.iter().enumerate().all(|(k, &c)| {
                    c.is_ascii_digit()
                        || (c == b'_'
                            && k > 0
                            && d[k - 1].is_ascii_digit()
                            && d.get(k + 1).is_some_and(u8::is_ascii_digit))
                });
            if !ok {
                return Err(bad());
            }
            let mag = d.iter().filter(|c| c.is_ascii_digit()).fold(0i32, |a, &c| {
                (a.saturating_mul(10))
                    .saturating_add(i32::from(c - b'0'))
                    .min(1_000_000)
            });
            let e = if eneg { -mag } else { mag };
            (&body[..i], e)
        }
        None => (body, 0),
    };
    let (int, frac) = match mant.find('.') {
        Some(i) => (&mant[..i], &mant[i + 1..]),
        None => (mant, ""),
    };
    // An underscore only between two digits, as `numeric_in` allows.
    let digits_ok = |p: &str| {
        let b = p.as_bytes();
        b.iter().enumerate().all(|(i, &c)| {
            c.is_ascii_digit()
                || (c == b'_'
                    && i > 0
                    && b[i - 1].is_ascii_digit()
                    && b.get(i + 1).is_some_and(u8::is_ascii_digit))
        })
    };
    if (int.is_empty() && frac.is_empty()) || !digits_ok(int) || !digits_ok(frac) {
        return Err(bad());
    }
    let mut m: i128 = 0;
    for b in int.bytes().chain(frac.bytes()).filter(|b| *b != b'_') {
        m = m
            .checked_mul(10)
            .and_then(|m| m.checked_add(i128::from(b - b'0')))
            .ok_or_else(overflow)?;
    }
    if m == 0 && exp > 0 {
        // Zero with any positive exponent is plain zero (scale cannot go
        // below 0), however large the exponent.
        return Ok(Numeric {
            mantissa: 0,
            scale: (frac.bytes().filter(|b| *b != b'_').count() as i32 - exp).max(0) as u16,
        });
    }
    let frac_len = frac.bytes().filter(|b| *b != b'_').count() as i32;
    let scale = frac_len - exp;
    let n = if scale >= 0 {
        Numeric {
            mantissa: m,
            scale: checked_scale(scale)?,
        }
    } else {
        Numeric {
            mantissa: m
                .checked_mul(pow10((-scale) as u32)?)
                .ok_or_else(overflow)?,
            scale: 0,
        }
    };
    Ok(Numeric {
        mantissa: if neg { -n.mantissa } else { n.mantissa },
        scale: n.scale,
    })
}
