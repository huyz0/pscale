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
    // The rest of the word is not looked at: neither may be an element.
    if starts(b"inf") || starts(b"nan") {
        return 3;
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
    let word = word.trim_start_matches(['+', '-']);
    let hex = word.get(..2).is_some_and(|w| w.eq_ignore_ascii_case("0x"));
    // How many steps of the exponent a digit is.
    let (digits, mark, per_digit) = match hex {
        true => (&word[2..], ['p', 'P'], 4),
        false => (word, ['e', 'E'], 1),
    };
    let (digits, exponent) = digits.split_once(mark).unwrap_or((digits, "0"));
    // One of so many digits is larger or smaller than any text of digits makes up for.
    let exponent: i64 = exponent.parse().unwrap_or(match exponent.starts_with('-') {
        true => i64::MIN / 2,
        false => i64::MAX / 2,
    });
    let (whole, part) = digits.split_once('.').unwrap_or((digits, ""));
    let first = |s: &str| s.bytes().position(|b| b != b'0').map(|i| i as i64);
    // Where its first digit is that is not 0: 0 for the last before the point.
    let place = match first(whole) {
        Some(i) => whole.len() as i64 - 1 - i,
        None => -1 - first(part).unwrap_or(0),
    };
    place * per_digit + exponent < 0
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

#[cfg(test)]
mod tests {
    use super::*;

    /// What no `real` is near to is 0 if it is too small, and refused if it is too large, however it is
    /// written: `strtof` says which.
    #[test]
    fn too_small_is_zero_and_too_large_is_refused() {
        let zeros = |n| "0".repeat(n);
        let small = [
            "1e-60".into(),
            "1000e-60".into(),
            "0.0001e-50".into(),
            "1e-99999999999999999999".into(),
            format!("0.{}1", zeros(60)),
            format!("{}1e-50", zeros(60)),
            format!("1{}e-120", zeros(50)),
            "0x1p-400".into(),
            format!("0x0.{}1p60", zeros(60)),
        ];
        let large = [
            "1e60".into(),
            "0.0001e60".into(),
            "0.001e99999999999999999999".into(),
            format!("1{}", zeros(60)),
            format!("{}1e50", zeros(60)),
            format!("0.{}1e120", zeros(60)),
            "0x1p400".into(),
            format!("0x1{}p-60", zeros(50)),
        ];
        let read_one = |text: &str| {
            let mut out = Vec::new();
            read(&format!("[{text}]"), &mut out).map(|()| out)
        };
        for text in &small {
            assert_eq!(read_one(text).unwrap(), 0f32.to_le_bytes(), "{text}");
            let negative = format!("-{text}");
            assert_eq!(
                read_one(&negative).unwrap(),
                (-0f32).to_le_bytes(),
                "{text}"
            );
        }
        for text in &large {
            let e = read_one(text).unwrap_err();
            assert_eq!(e.state, SqlState::NumericValueOutOfRange, "{text}");
        }
    }
}
