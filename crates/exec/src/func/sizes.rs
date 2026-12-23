//! Sizes in bytes as people write them (`dbsize.c`).

use super::kernel::{Int8, Num, Out, Text};
use super::table;
use crate::error::{ExecError, Result, SqlState};
use crate::scalar::numeric::{self, to_i64};
use crate::types::Numeric;

table! {
    2288 "pg_size_pretty" (n: Int8) -> Text |out| = pretty(n, out);
    3166 "pg_size_pretty" (n: Num) -> Text |out| = pretty_numeric(n, out);
    3334 "pg_size_bytes" (s: Text) -> Int8 = bytes(s);
}

/// The units, each worth 1,024 of the one before.
const UNITS: [&str; 6] = ["bytes", "kB", "MB", "GB", "TB", "PB"];

/// How many of a unit are shown before the next is taken: of bytes, and of
/// the halves that all other units are counted in until they are rounded.
const MOST: [i64; 2] = [10 * 1024, 20 * 1024 - 1];

fn put(n: impl std::fmt::Display, unit: usize, out: &mut Out<'_>) -> Result<()> {
    out.put(format!("{n} {}", UNITS[unit]).as_bytes()) // ALLOC: some 50 bytes
}

fn pretty(mut n: i64, out: &mut Out<'_>) -> Result<()> {
    let mut unit = 0;
    while unit < UNITS.len() - 1 && n.unsigned_abs() >= MOST[unit.min(1)] as u64 {
        // The first step is to halves, and every other from halves to halves.
        n /= if unit == 0 { 512 } else { 1024 };
        unit += 1;
    }
    if unit > 0 {
        // Half away from zero; it is far from the ends of its range.
        n = (n + if n < 0 { -1 } else { 1 }) / 2;
    }
    put(n, unit, out)
}

fn pretty_numeric(mut n: Numeric, out: &mut Out<'_>) -> Result<()> {
    let whole = |mantissa: i64| Numeric {
        mantissa: mantissa.into(),
        scale: 0,
    };
    let divide = |n: Numeric, by: i64| super::numeric::div(n, whole(by));
    let mut unit = 0;
    while unit < UNITS.len() - 1 {
        let most = MOST[unit.min(1)];
        let within = n.is_nan() || numeric::cmp(n, whole(most)).is_ge();
        if !within && numeric::cmp(n, whole(-most)).is_gt() {
            break;
        }
        n = divide(n, if unit == 0 { 512 } else { 1024 })?;
        unit += 1;
    }
    if unit > 0 {
        let up = if numeric::cmp(n, whole(0)).is_ge() {
            1
        } else {
            -1
        };
        n = divide(numeric::add(n, whole(up))?, 2)?;
    }
    put(n, unit, out)
}

fn invalid(s: &str) -> ExecError {
    let message = format!("invalid size: \"{s}\"");
    ExecError::new(SqlState::InvalidParameterValue, message)
}

/// `pg_size_bytes`: a number, and a unit if one follows.
fn bytes(s: &[u8]) -> Result<i64> {
    let s = std::str::from_utf8(s).expect("text is UTF-8");
    let space = |c: char| matches!(c, ' ' | '\t'..='\r');
    let text = s.trim_start_matches(space);
    let b = text.as_bytes();
    let digits = |from: usize| b[from..].iter().take_while(|b| b.is_ascii_digit()).count();
    let sign = usize::from(matches!(b.first(), Some(b'-' | b'+')));
    let mut end = sign + digits(sign);
    let mut any = end > sign;
    if b.get(end) == Some(&b'.') {
        let more = digits(end + 1);
        end += 1 + more;
        any |= more > 0;
    }
    if !any {
        return Err(invalid(s));
    }
    if matches!(b.get(end), Some(b'e' | b'E')) {
        // As `strtol` reads it: an exponent, or the start of a unit.
        let spaces = b[end + 1..]
            .iter()
            .take_while(|b| space(char::from(**b)))
            .count();
        let at = end + 1 + spaces;
        let at = at + usize::from(matches!(b.get(at), Some(b'-' | b'+')));
        let more = digits(at);
        if more > 0 {
            end = at + more;
        }
    }
    // Without its last zeros, so that a long one can be multiplied.
    let mut n = numeric::normalize(numeric::parse(&text[..end])?);
    let unit = text[end..].trim_matches(space);
    if !unit.is_empty() {
        let is = |name: &&str| unit.eq_ignore_ascii_case(name);
        let found = UNITS.iter().position(&is).or(is(&"B").then_some(0));
        let power = found.ok_or_else(|| {
            invalid(s)
                .with_detail(format!("Invalid size unit: \"{unit}\"."))
                .with_hint(r#"Valid units are "bytes", "B", "kB", "MB", "GB", "TB", and "PB"."#)
        })?;
        let worth = Numeric {
            mantissa: 1 << (10 * power),
            scale: 0,
        };
        if power > 0 {
            n = numeric::mul(worth, n)?;
        }
    }
    to_i64(n, "bigint")?
        .ok_or_else(|| ExecError::new(SqlState::NumericValueOutOfRange, "bigint out of range"))
}
