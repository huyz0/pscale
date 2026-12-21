//! Postgres 17's input and output functions for the executed types
//! (`int4in`, `float8in`, `float8out`, `boolin`, `date_in`, ...), with
//! `DateStyle = ISO` and `extra_float_digits = 1`, the defaults.

use crate::error::{ExecError, Result, SqlState};
use crate::types::TypeKind;

fn invalid(kind: TypeKind, s: &str) -> ExecError {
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

/// `int2in`, `int4in`, `int8in` (`pg_strtoint*_safe`): whitespace around,
/// a sign, decimal or `0x`/`0o`/`0b` digits, single `_` between digits.
pub fn parse_int(s: &str, kind: TypeKind) -> Result<i64> {
    let (min, max) = match kind {
        TypeKind::Int2 => (i64::from(i16::MIN), i64::from(i16::MAX)),
        TypeKind::Int4 => (i64::from(i32::MIN), i64::from(i32::MAX)),
        _ => (i64::MIN, i64::MAX),
    };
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

/// `strtod`'s hexadecimal form: `0x` digits, an optional `.` and fraction
/// digits, an optional binary exponent `p[+-]n`; sign already removed.
/// The first 15 significant hex digits (60 bits) are kept with a sticky
/// bit for the rest, so the one conversion to `f64` rounds once.
fn parse_hex_float(h: &str) -> Option<f64> {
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
    let v = (m | u64::from(sticky)) as f64;
    let mut k = shift.clamp(-3000, 3000) as i32;
    let mut v = v;
    while k != 0 {
        let step = k.clamp(-1000, 1000);
        v *= 2f64.powi(step);
        k -= step;
    }
    Some(v)
}

/// `float8in`: `strtod`'s decimal and hexadecimal syntax and `NaN`,
/// `Infinity`, `inf` in any case; a finite value that overflows or
/// underflows is `22003`.
pub fn parse_float8(s: &str) -> Result<f64> {
    let t = s.trim_matches(|c: char| c.is_ascii_whitespace());
    let unsigned = t.trim_start_matches(['+', '-']);
    let hex = unsigned.len() + 1 == t.len() || unsigned.len() == t.len();
    let v: f64 = match unsigned
        .strip_prefix("0x")
        .or_else(|| unsigned.strip_prefix("0X"))
    {
        Some(h) if hex => {
            let v = parse_hex_float(h).ok_or_else(|| invalid(TypeKind::Float8, s))?;
            if t.starts_with('-') { -v } else { v }
        }
        _ => t.parse().map_err(|_| invalid(TypeKind::Float8, s))?,
    };
    let body = t.trim_start_matches(['+', '-']).to_ascii_lowercase();
    let named = matches!(body.as_str(), "inf" | "infinity" | "nan");
    if !named {
        let mantissa = match body.strip_prefix("0x") {
            Some(h) => h.split('p').next().unwrap_or(""),
            None => body.split('e').next().unwrap_or(""),
        };
        let nonzero = mantissa.bytes().any(|b| b.is_ascii_hexdigit() && b != b'0');
        if v.is_infinite() || (v == 0.0 && nonzero) {
            return Err(ExecError::new(
                SqlState::NumericValueOutOfRange,
                format!("\"{t}\" is out of range for type double precision"),
            ));
        }
    }
    Ok(v)
}

/// Postgres prints the shortest digits with Ryu, which breaks an exact tie
/// between two shortest candidates toward the even one; Rust's shortest
/// formatting takes the upper. When the last digit is odd, the one below
/// also reads back as `v`, and `v` lies exactly halfway, take the even one.
fn ties_to_even(v: f64, exp: i32, digits: &mut String) {
    let n = digits.len();
    let last = digits.as_bytes()[n - 1];
    if last.is_multiple_of(2) {
        return;
    }
    let mut lower = digits.clone();
    lower.truncate(n - 1);
    lower.push(char::from(last - 1));
    let text = format!("{}.{}e{exp}", &lower[..1], &lower[1..]);
    if text.parse::<f64>().ok() != Some(v.abs()) {
        return;
    }
    // A double's exact decimal expansion has at most 767 significant digits.
    let exact = format!("{:.800e}", v.abs());
    let exact: String = exact
        .split('e')
        .next()
        .unwrap_or("")
        .chars()
        .filter(char::is_ascii_digit)
        .collect();
    let rest = exact.as_bytes().get(n..).unwrap_or(&[]);
    if rest.first() == Some(&b'5') && rest[1..].iter().all(|&b| b == b'0') {
        *digits = lower;
    }
}

/// `float8out` with `extra_float_digits = 1`: the shortest digits that
/// read back exactly, in `%g`'s shape with 15 as the switch to exponents.
pub fn format_float8(v: f64, out: &mut String) {
    if v.is_nan() {
        out.push_str("NaN");
        return;
    }
    if v.is_infinite() {
        out.push_str(if v > 0.0 { "Infinity" } else { "-Infinity" });
        return;
    }
    if v == 0.0 {
        out.push_str(if v.is_sign_negative() { "-0" } else { "0" });
        return;
    }
    // Rust's `{:e}` is the shortest round-trip digits: "-1.2345e-7".
    let e = format!("{v:e}");
    let (mant, exp) = e.split_once('e').unwrap_or((&e, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let (neg, mant) = match mant.strip_prefix('-') {
        Some(m) => (true, m),
        None => (false, mant),
    };
    let mut digits: String = mant.chars().filter(char::is_ascii_digit).collect();
    ties_to_even(v, exp, &mut digits);
    if neg {
        out.push('-');
    }
    let n = digits.len() as i32;
    if !(-4..15).contains(&exp) {
        out.push_str(&digits[..1]);
        if n > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        out.push('e');
        out.push(if exp < 0 { '-' } else { '+' });
        let a = exp.unsigned_abs();
        if a < 10 {
            out.push('0');
        }
        out.push_str(&a.to_string());
    } else if exp < 0 {
        out.push_str("0.");
        for _ in 0..(-exp - 1) {
            out.push('0');
        }
        out.push_str(&digits);
    } else if n <= exp + 1 {
        out.push_str(&digits);
        for _ in 0..(exp + 1 - n) {
            out.push('0');
        }
    } else {
        let point = (exp + 1) as usize;
        out.push_str(&digits[..point]);
        out.push('.');
        out.push_str(&digits[point..]);
    }
}

/// `boolin`: `t`, `true`, `y`, `yes`, `on`, `1` and their opposites, any
/// unique prefix, any case, whitespace around.
pub fn parse_bool(s: &str) -> Result<bool> {
    let t = s
        .trim_matches(|c: char| c.is_ascii_whitespace())
        .to_ascii_lowercase();
    let prefix_of = |word: &str, min: usize| t.len() >= min && word.starts_with(t.as_str());
    let v = match t.as_bytes().first() {
        Some(b't') if prefix_of("true", 1) => Some(true),
        Some(b'f') if prefix_of("false", 1) => Some(false),
        Some(b'y') if prefix_of("yes", 1) => Some(true),
        Some(b'n') if prefix_of("no", 1) => Some(false),
        Some(b'o') if prefix_of("on", 2) => Some(true),
        Some(b'o') if prefix_of("off", 2) => Some(false),
        Some(b'1') if t.len() == 1 => Some(true),
        Some(b'0') if t.len() == 1 => Some(false),
        _ => None,
    };
    v.ok_or_else(|| invalid(TypeKind::Bool, s))
}

/// `boolout`.
pub fn format_bool(v: bool) -> &'static str {
    if v { "t" } else { "f" }
}
