//! `vector_in`.

use super::{MOST, check_dims, check_element};
use crate::error::{ExecError, Result, SqlState};
use crate::scalar::text::{invalid, parse_float4};
use crate::types::TypeKind;

/// `vector_isspace`.
fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t'..=b'\r')
}

fn skip_spaces(b: &[u8]) -> &[u8] {
    let n = b.iter().take_while(|b| is_space(**b)).count();
    &b[n..]
}

fn digits(b: &[u8], is: impl Fn(&u8) -> bool) -> usize {
    b.iter().take_while(|b| is(b)).count()
}

/// How many bytes `strtof` reads of a number after its sign, 0 if none begins here.
fn number(b: &[u8]) -> usize {
    let starts = |word: &[u8]| {
        b.get(..word.len())
            .is_some_and(|b| b.eq_ignore_ascii_case(word))
    };
    if starts(b"infinity") {
        return 8;
    }
    if starts(b"inf") {
        return 3;
    }
    if starts(b"nan") {
        // A note in brackets belongs to it.
        let word = digits(b.get(4..).unwrap_or_default(), |b| {
            b.is_ascii_alphanumeric() || *b == b'_'
        });
        let note = b.get(3) == Some(&b'(') && b.get(4 + word) == Some(&b')');
        return if note { 5 + word } else { 3 };
    }
    if starts(b"0x") {
        let n = mantissa(&b[2..], u8::is_ascii_hexdigit);
        if n > 0 {
            return 2 + n + exponent(&b[2 + n..], b'p');
        }
        return 1;
    }
    match mantissa(b, u8::is_ascii_digit) {
        0 => 0,
        n => n + exponent(&b[n..], b'e'),
    }
}

/// Digits with at most one point among them, 0 without a digit.
fn mantissa(b: &[u8], is: impl Fn(&u8) -> bool) -> usize {
    let whole = digits(b, &is);
    let part = match b.get(whole) {
        Some(b'.') => digits(&b[whole + 1..], &is),
        _ => return whole,
    };
    match whole + part {
        0 => 0,
        n => n + 1,
    }
}

fn exponent(b: &[u8], letter: u8) -> usize {
    if !b.first().is_some_and(|b| b.eq_ignore_ascii_case(&letter)) {
        return 0;
    }
    let sign = usize::from(matches!(b.get(1), Some(b'+' | b'-')));
    match digits(&b[1 + sign..], u8::is_ascii_digit) {
        0 => 0,
        n => 1 + sign + n,
    }
}

/// `strtof`: the number at the start of `text`, and its length. One too near to zero is 0.
fn element(text: &str) -> Result<Option<(f32, usize)>> {
    let b = text.as_bytes();
    let sign = usize::from(matches!(b.first(), Some(b'+' | b'-')));
    let n = match number(&b[sign..]) {
        0 => return Ok(None),
        n => sign + n,
    };
    let word = &text[..n];
    let v = match b[sign] {
        b'n' | b'N' => f32::NAN,
        b'i' | b'I' => f32::INFINITY,
        _ => match parse_float4(word) {
            Ok(v) => v,
            // Which is so for one that is too large and for one too small.
            Err(_) if is_small(word) => 0.0_f32.copysign(if b[0] == b'-' { -1.0 } else { 1.0 }),
            Err(_) => {
                return Err(ExecError::new(
                    SqlState::NumericValueOutOfRange,
                    format!("\"{word}\" is out of range for type vector"),
                ));
            }
        },
    };
    check_element(v)?;
    Ok(Some((v, n)))
}

/// Whether a number that no `real` is near to is too small, not too large.
fn is_small(word: &str) -> bool {
    super::super::text::parse_float8(word).is_ok_and(|v| v.abs() < 1.0) || {
        // Nor is a double: then its exponent says.
        let hex = word.contains(['x', 'X']);
        let mark = if hex { ['p', 'P'] } else { ['e', 'E'] };
        word.split(mark).nth(1).is_some_and(|e| e.starts_with('-'))
    }
}

/// Appends the elements that `text` has, as they are stored.
pub(crate) fn read(text: &str, out: &mut Vec<u8>) -> Result<()> {
    let bad = || invalid(TypeKind::Vector, text);
    let b = text.as_bytes();
    let Some((b'[', mut rest)) = skip_spaces(b).split_first() else {
        return Err(bad().with_detail("Vector contents must start with \"[\"."));
    };
    rest = skip_spaces(rest);
    if rest.first() == Some(&b']') {
        return check_dims(0);
    }
    for dims in 0.. {
        if dims == MOST {
            return check_dims(dims + 1);
        }
        rest = skip_spaces(rest);
        // What was passed over is ASCII, so this is where a character begins.
        let at = &text[b.len() - rest.len()..];
        let (v, n) = element(at)?.ok_or_else(bad)?;
        out.extend_from_slice(&v.to_le_bytes());
        rest = skip_spaces(&rest[n..]);
        match rest.split_first() {
            Some((b',', after)) => rest = after,
            Some((b']', after)) => {
                rest = after;
                break;
            }
            _ => return Err(bad()),
        }
    }
    if !skip_spaces(rest).is_empty() {
        return Err(bad().with_detail("Junk after closing right brace."));
    }
    Ok(())
}
