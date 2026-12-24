//! `real` and `double precision` as text: `float4in`, `float8in`,
//! `float4out`, `float8out`.

use super::text::invalid;
use crate::error::{ExecError, Result, SqlState};
use crate::types::TypeKind;
use pscale_float::{FLOAT_LEN, float4_out, float8_out, rounded_out};

/// `strtod`'s hexadecimal form: `0x` digits, an optional `.` and fraction
/// digits, an optional binary exponent `p[+-]n`; sign already removed.
/// The first 15 significant hex digits (60 bits) are kept with a sticky
/// bit for the rest, so the one conversion to a float rounds once: the
/// value is the first result times two to the second.
fn hex_parts(h: &str) -> Option<(u64, i32)> {
    let (mant, exp) = match h.find(['p', 'P']) {
        Some(i) => {
            let t = &h[i + 1..];
            let (neg, d) = match t.as_bytes().first() {
                Some(b'-') => (true, &t[1..]),
                Some(b'+') => (false, &t[1..]),
                _ => (false, t),
            };
            if d.is_empty() || !d.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            let mag = d
                .bytes()
                .fold(0i64, |a, c| (a * 10 + i64::from(c - b'0')).min(1 << 40));
            (&h[..i], if neg { -mag } else { mag })
        }
        None => (h, 0),
    };
    let (int, frac) = mant.split_once('.').unwrap_or((mant, ""));
    if int.is_empty() && frac.is_empty() {
        return None;
    }
    let (mut m, mut kept, mut sticky, mut shift) = (0u64, 0, false, exp);
    for (c, in_frac) in int
        .chars()
        .map(|c| (c, false))
        .chain(frac.chars().map(|c| (c, true)))
    {
        let d = u64::from(c.to_digit(16)?);
        if m == 0 && d == 0 {
            if in_frac {
                shift -= 4;
            }
            continue;
        }
        if kept < 15 {
            m = m * 16 + d;
            kept += 1;
            if in_frac {
                shift -= 4;
            }
        } else {
            sticky |= d != 0;
            if !in_frac {
                shift += 4;
            }
        }
    }
    Some((m | u64::from(sticky), shift.clamp(-3000, 3000) as i32))
}

/// `m * 2^k` rounded once, to even on a tie, to `precision` bits, or to
/// fewer below `2^lowest`, where the target's subnormals start.
fn round_binary(m: u64, k: i32, precision: i32, lowest: i32) -> f64 {
    let bits = 64 - m.leading_zeros() as i32;
    let kept = precision - (lowest - (bits - 1 + k)).max(0);
    let cut = bits - kept;
    if cut <= 0 {
        return scale(m as f64, k);
    }
    if kept < 0 || m == 0 {
        return 0.0;
    }
    let (q, rest, half) = (
        m.checked_shr(cut as u32).unwrap_or(0),
        m & (u64::MAX >> (64 - cut)),
        1 << (cut - 1),
    );
    let up = rest > half || (rest == half && q % 2 == 1);
    scale((q + u64::from(up)) as f64, k + cut)
}

/// `v * 2^k`.
fn scale(mut v: f64, mut k: i32) -> f64 {
    while k != 0 {
        let step = k.clamp(-1000, 1000);
        v *= 2f64.powi(step);
        k -= step;
    }
    v
}

/// `float8in`: `strtod`'s decimal and hexadecimal syntax and `NaN`,
/// `Infinity`, `inf` in any case; a finite value that overflows or
/// underflows is `22003`.
pub fn parse_float8(s: &str) -> Result<f64> {
    parse_float(
        s,
        TypeKind::Float8,
        |t| t.parse().ok(),
        |m, k| round_binary(m, k, 53, -1022),
        |v| v,
    )
}

/// `float4in`: as [`parse_float8`], rounded once to `real` (`strtof`).
pub fn parse_float4(s: &str) -> Result<f32> {
    parse_float(
        s,
        TypeKind::Float4,
        |t| t.parse().ok(),
        |m, k| round_binary(m, k, 24, -126) as f32,
        f64::from,
    )
}

fn parse_float<T: Copy + std::ops::Neg<Output = T>>(
    s: &str,
    kind: TypeKind,
    decimal: impl Fn(&str) -> Option<T>,
    hexadecimal: impl Fn(u64, i32) -> T,
    wide: impl Fn(T) -> f64,
) -> Result<T> {
    let t = s.trim_matches(|c: char| matches!(c, ' ' | '\t'..='\r'));
    let (neg, unsigned) = match t.strip_prefix('-') {
        Some(u) => (true, u),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    let hex = unsigned
        .strip_prefix("0x")
        .or_else(|| unsigned.strip_prefix("0X"));
    let v = match hex {
        Some(h) => hex_parts(h).map(|(m, k)| hexadecimal(m, k)),
        None if unsigned.starts_with(['+', '-']) => None,
        None => decimal(unsigned),
    };
    let v = v.ok_or_else(|| invalid(kind, s))?;
    if wide(v).is_infinite() || wide(v) == 0.0 {
        // `Infinity` as written is a value; the digits before the exponent
        // tell a zero from an underflow.
        let named = hex.is_none() && unsigned.starts_with(['i', 'I']);
        let (digits, exponent) = match hex {
            Some(h) => (h, ['p', 'P']),
            None => (unsigned, ['e', 'E']),
        };
        let mantissa = digits.split(exponent).next().unwrap_or("");
        let nonzero = mantissa.bytes().any(|b| b.is_ascii_hexdigit() && b != b'0');
        if !named && (wide(v) != 0.0 || nonzero) {
            return Err(ExecError::new(
                SqlState::NumericValueOutOfRange,
                format!("\"{t}\" is out of range for type {}", kind.name()),
            ));
        }
    }
    Ok(if neg { -v } else { v })
}

pub(super) fn push_ascii(out: &mut String, text: &[u8]) {
    out.push_str(std::str::from_utf8(text).unwrap_or_default());
}

/// Appends `float8out`'s text: the shortest that reads back, or 15
/// digits less with `extra_float_digits` below 1.
pub fn format_float8(v: f64, extra_float_digits: i8, out: &mut String) {
    let buf = &mut [0; FLOAT_LEN];
    push_ascii(
        out,
        match extra_float_digits {
            1.. => float8_out(v, buf),
            less => rounded_out(v, (15 + less).max(1) as usize, buf),
        },
    );
}

/// Appends `float4out`'s text: as [`format_float8`], from 6 digits.
pub fn format_float4(v: f32, extra_float_digits: i8, out: &mut String) {
    let buf = &mut [0; FLOAT_LEN];
    push_ascii(
        out,
        match extra_float_digits {
            1.. => float4_out(v, buf),
            less => rounded_out(v.into(), (6 + less).max(1) as usize, buf),
        },
    );
}
