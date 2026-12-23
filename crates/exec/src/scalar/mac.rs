//! `macaddr` and `macaddr8`: a port of Postgres's `mac.c` and `mac8.c`. An
//! address is a number whose first byte is the highest, of 48 or 64 bits.

use crate::error::{ExecError, Result, SqlState};

/// The number a column holds for a `macaddr`, which has 48 bits.
#[inline]
pub fn key(v: u64) -> i64 {
    v as i64
}

/// The address of [`key`].
#[inline]
pub fn of_key(k: i64) -> u64 {
    k as u64
}

/// The number a column holds for a `macaddr8`, which orders as addresses do.
#[inline]
pub fn wide_key(v: u64) -> i64 {
    (v ^ 1 << 63) as i64
}

/// The address of [`wide_key`].
#[inline]
pub fn of_wide_key(k: i64) -> u64 {
    k as u64 ^ 1 << 63
}

/// Appends the last `n` bytes of `v`.
pub fn write(v: u64, n: usize, out: &mut String) {
    let mut line = [b':'; 24];
    for (b, at) in v.to_be_bytes()[8 - n..]
        .iter()
        .zip(line.chunks_exact_mut(3))
    {
        let digit = |d: u8| b"0123456789abcdef"[usize::from(d)];
        (at[0], at[1]) = (digit(b >> 4), digit(b & 15));
    }
    out.push_str(std::str::from_utf8(&line[..3 * n - 1]).unwrap_or_default());
}

/// `%x` of `scanf`, of at most `most` characters: its blanks, sign and
/// `0x` are taken too.
fn scan_hex(b: &[u8], at: &mut usize, most: usize) -> Option<u32> {
    while b.get(*at).is_some_and(|c| is_space(*c)) {
        *at += 1;
    }
    let b = &b[..b.len().min(at.saturating_add(most))];
    let negative = b.get(*at) == Some(&b'-');
    if matches!(b.get(*at), Some(b'-' | b'+')) {
        *at += 1;
    }
    let digit = |at: usize| b.get(at).and_then(|c| char::from(*c).to_digit(16));
    let mut any = false;
    if b.get(*at) == Some(&b'0') && matches!(b.get(*at + 1), Some(b'x' | b'X')) {
        // Zero, if no digit follows.
        any = true;
        *at += 2;
    }
    let (mut v, mut whole) = (0u64, true);
    while let Some(d) = digit(*at) {
        // Past its largest value `strtoul` gives that one, whatever the sign.
        whole &= v >> 60 == 0;
        v = if whole {
            v << 4 | u64::from(d)
        } else {
            u64::MAX
        };
        any = true;
        *at += 1;
    }
    let v = if negative && whole {
        v.wrapping_neg()
    } else {
        v
    };
    any.then_some(v as u32)
}

/// `isspace` in the `C` locale.
fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t'..=b'\r')
}

/// The six numbers of a notation: `gaps` are what stands after each but the
/// last, 0 for nothing.
fn six(b: &[u8], gaps: [u8; 5], most: usize) -> Option<[u32; 6]> {
    let (mut six, mut at) = ([0; 6], 0);
    for (i, n) in six.iter_mut().enumerate() {
        *n = scan_hex(b, &mut at, most)?;
        match gaps.get(i) {
            None | Some(0) => {}
            Some(gap) if b.get(at) == Some(gap) => at += 1,
            _ => return None,
        }
    }
    b[at..].iter().all(|c| is_space(*c)).then_some(six)
}

/// Reads a `macaddr`.
pub fn parse(s: &str) -> Result<u64> {
    const ANY: usize = usize::MAX;
    let (c, d) = (b':', b'-');
    let notations = [
        ([c; 5], ANY),
        ([d; 5], ANY),
        ([0, 0, c, 0, 0], 2),
        ([0, 0, d, 0, 0], 2),
        ([0, b'.', 0, b'.', 0], 2),
        ([0, d, 0, d, 0], 2),
        ([0; 5], 2),
    ];
    let b = s.as_bytes();
    let found = notations
        .iter()
        .find_map(|(gaps, most)| six(b, *gaps, *most));
    let six = found.ok_or_else(|| {
        let e = format!("invalid input syntax for type macaddr: \"{s}\"");
        ExecError::new(SqlState::InvalidTextRepresentation, e)
    })?;
    if six.iter().any(|n| *n > 255) {
        let e = format!("invalid octet value in \"macaddr\" value: \"{s}\"");
        return Err(ExecError::new(SqlState::NumericValueOutOfRange, e));
    }
    Ok(six.iter().fold(0, |v, n| v << 8 | u64::from(*n)))
}

/// Reads a `macaddr8`; one of six bytes is widened as [`widen`] does.
pub fn parse8(s: &str) -> Result<u64> {
    bytes8(s.as_bytes()).ok_or_else(|| {
        let e = format!("invalid input syntax for type macaddr8: \"{s}\"");
        ExecError::new(SqlState::InvalidTextRepresentation, e)
    })
}

fn bytes8(b: &[u8]) -> Option<u64> {
    let mut at = b.iter().take_while(|c| is_space(**c)).count();
    let (mut v, mut count, mut spacer) = (0u64, 0, None);
    // Digits come in pairs; a last one alone is not looked at.
    while at + 1 < b.len() {
        let digit = |at: usize| char::from(b[at]).to_digit(16);
        count += 1;
        if count > 8 {
            return None;
        }
        v = v << 8 | u64::from(digit(at)? << 4 | digit(at + 1)?);
        at += 2;
        if let Some(c @ (b':' | b'-' | b'.')) = b.get(at) {
            if *spacer.get_or_insert(*c) != *c {
                return None;
            }
            at += 1;
        }
        if matches!(count, 6 | 8) && b.get(at).is_some_and(|c| is_space(*c)) {
            if !b[at..].iter().all(|c| is_space(*c)) {
                return None;
            }
            break;
        }
    }
    match count {
        6 => Some(widen(v)),
        8 => Some(v),
        _ => None,
    }
}

/// A `macaddr` as a `macaddr8`: `ff:fe` in its middle.
#[inline]
pub fn widen(v: u64) -> u64 {
    (v >> 24) << 40 | 0xFF_FE00_0000 | v & 0xFF_FFFF
}

/// A `macaddr8` as a `macaddr`, if it is one widened.
pub fn narrow(v: u64) -> Result<u64> {
    if v >> 24 & 0xFFFF != 0xFFFE {
        let e = "macaddr8 data out of range to convert to macaddr";
        let hint = "Only addresses that have FF and FE as values in the \
                    4th and 5th bytes from the left, for example \
                    xx:xx:xx:ff:fe:xx:xx:xx, are eligible to be converted \
                    from macaddr8 to macaddr.";
        return Err(ExecError::new(SqlState::NumericValueOutOfRange, e).with_hint(hint));
    }
    Ok(v >> 40 << 24 | v & 0xFF_FFFF)
}
