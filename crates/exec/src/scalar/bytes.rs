//! `bytea`, `uuid` and `oid` as text: `byteain` and `byteaout` (`hex`
//! format), `uuid_in` and `uuid_out`, `oidin`.

use crate::error::{ExecError, Result, SqlState};

fn invalid(ty: &str, s: &str) -> ExecError {
    ExecError::new(
        SqlState::InvalidTextRepresentation,
        format!("invalid input syntax for type {ty}: \"{s}\""),
    )
}

pub(crate) const HEX: &[u8; 16] = b"0123456789abcdef";

/// Appends `b` in lower-case hexadecimal.
pub fn push_hex(b: &[u8], out: &mut String) {
    out.reserve(2 * b.len());
    for &x in b {
        out.push(char::from(HEX[usize::from(x >> 4)]));
        out.push(char::from(HEX[usize::from(x & 15)]));
    }
}

/// The setting `bytea_output`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ByteaOutput {
    /// `\x` and two digits a byte.
    #[default]
    Hex,
    /// Printable ASCII as it is, other bytes as `\ooo`.
    Escape,
}

/// `byteaout`.
pub fn format_bytea(b: &[u8], style: ByteaOutput, out: &mut String) {
    if style == ByteaOutput::Hex {
        out.push_str("\\x");
        return push_hex(b, out);
    }
    for &x in b {
        match x {
            b'\\' => out.push_str("\\\\"),
            b' '..=b'~' => out.push(x.into()),
            _ => {
                out.push('\\');
                for shift in [6, 3, 0] {
                    out.push((b'0' + (x >> shift & 7)).into());
                }
            }
        }
    }
}

/// `byteaout` a part at a time, for text that is long: each is in `text` when `put` has it.
pub(crate) fn bytea_parts(
    b: &[u8],
    style: ByteaOutput,
    text: &mut String,
    mut put: impl FnMut(&str) -> Result<()>,
) -> Result<()> {
    if style == ByteaOutput::Hex {
        put("\\x")?;
    }
    for part in b.chunks(1 << 10) {
        text.clear();
        match style {
            ByteaOutput::Hex => push_hex(part, text),
            ByteaOutput::Escape => format_bytea(part, style, text),
        }
        put(text)?;
    }
    Ok(())
}

/// Each byte's value as a hexadecimal digit, or [`NO_DIGIT`].
const DIGITS: [u8; 256] = {
    let mut t = [NO_DIGIT; 256];
    let mut i = 0;
    while i < 16 {
        let c = b"0123456789abcdef"[i];
        t[c as usize] = i as u8;
        t[c.to_ascii_uppercase() as usize] = i as u8;
        i += 1;
    }
    t
};
const NO_DIGIT: u8 = 0xFF;

fn nibble(c: u8) -> Option<u8> {
    match DIGITS[c as usize] {
        NO_DIGIT => None,
        d => Some(d),
    }
}

/// The character that starts at byte `i` of a text, for a message.
pub(crate) fn char_at(s: &[u8], i: usize) -> char {
    String::from_utf8_lossy(&s[i..s.len().min(i + 4)])
        .chars()
        .next()
        .unwrap_or_default()
}

/// `hex_decode`: pairs of digits, with blanks between pairs.
pub(crate) fn decode_hex(b: &[u8], out: &mut Vec<u8>) -> Result<()> {
    let bad = |m: String| ExecError::new(SqlState::InvalidParameterValue, m);
    let digit = |i: usize| {
        nibble(b[i]).ok_or_else(|| {
            let c = char_at(b, i);
            bad(format!("invalid hexadecimal digit: \"{c}\""))
        })
    };
    // Pairs up to the first blank or error, which is found again below.
    let (pairs, _) = b.as_chunks::<2>();
    let from = out.len();
    out.extend(
        pairs
            .iter()
            .map(|[h, l]| (DIGITS[*h as usize], DIGITS[*l as usize]))
            .take_while(|(h, l)| (h | l) != NO_DIGIT)
            .map(|(h, l)| h << 4 | l),
    );
    let mut i = 2 * (out.len() - from);
    while i < b.len() {
        if matches!(b[i], b' ' | b'\n' | b'\t' | b'\r') {
            i += 1;
            continue;
        }
        let high = digit(i)?;
        if i + 1 == b.len() {
            return Err(bad("invalid hexadecimal data: odd number of digits".into()));
        }
        out.push(high << 4 | digit(i + 1)?);
        i += 2;
    }
    Ok(())
}

/// `byteain`: `\x` and hexadecimal, or the escape format (`\\` and `\ooo`),
/// appended to `out`; never longer than `s`.
pub fn parse_bytea(s: &str, out: &mut Vec<u8>) -> Result<()> {
    if let Some(h) = s.strip_prefix("\\x") {
        return decode_hex(h.as_bytes(), out);
    }
    decode_escape(s.as_bytes(), out)
}

/// The escape format alone.
pub(crate) fn decode_escape(s: &[u8], out: &mut Vec<u8>) -> Result<()> {
    let mut rest = s;
    loop {
        rest = match rest {
            [] => return Ok(()),
            [b'\\', b'\\', tail @ ..] => {
                out.push(b'\\');
                tail
            }
            [
                b'\\',
                a @ b'0'..=b'3',
                b @ b'0'..=b'7',
                c @ b'0'..=b'7',
                tail @ ..,
            ] => {
                out.push((a - b'0') << 6 | (b - b'0') << 3 | (c - b'0'));
                tail
            }
            [b'\\', ..] => {
                return Err(ExecError::new(
                    SqlState::InvalidTextRepresentation,
                    "invalid input syntax for type bytea",
                ));
            }
            [x, tail @ ..] => {
                out.push(*x);
                tail
            }
        };
    }
}

/// `uuid_in`: 32 digits, a hyphen allowed after any group of four, the
/// whole in braces or not.
pub fn parse_uuid(s: &str) -> Result<[u8; 16]> {
    let read = || {
        let b = s.as_bytes();
        let (mut rest, braces) = match b.strip_prefix(b"{") {
            Some(r) => (r, true),
            None => (b, false),
        };
        let mut out = [0u8; 16];
        for (i, o) in out.iter_mut().enumerate() {
            let [h, l, tail @ ..] = rest else {
                return None;
            };
            *o = nibble(*h)? << 4 | nibble(*l)?;
            rest = match tail {
                [b'-', t @ ..] if i % 2 == 1 && i < 15 => t,
                t => t,
            };
        }
        let end: &[u8] = if braces { b"}" } else { b"" };
        (rest == end).then_some(out)
    };
    read().ok_or_else(|| invalid("uuid", s))
}

/// `uuid_out`.
pub fn format_uuid(u: [u8; 16], out: &mut String) {
    let mut at = 0;
    for (i, n) in [4, 2, 2, 2, 6].into_iter().enumerate() {
        if i > 0 {
            out.push('-');
        }
        push_hex(&u[at..at + n], out);
        at += n;
    }
}

/// `oidin`, or the like for the type `ty` (`uint32in_subr` over `strtoul` with base 0): decimal, `0x`
/// hexadecimal, `0b` binary or `0` octal, whose sign wraps; a value that is neither a
/// `uint32` nor a sign-extended `int32` is `22003`.
pub fn parse_oid(s: &str, ty: &str) -> Result<u32> {
    let (v, rest) = first_oid(s, ty)?;
    match rest.chars().all(is_space) {
        true => Ok(v),
        false => Err(invalid(ty, s)),
    }
}

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t'..='\r')
}

/// The number that `s` begins with, as [`parse_oid`] reads it, and what is after it.
pub(crate) fn first_oid<'a>(s: &'a str, ty: &str) -> Result<(u32, &'a str)> {
    let t = s.trim_start_matches(is_space);
    let (neg, t) = match t.strip_prefix('-') {
        Some(t) => (true, t),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    let prefixed = |lower: &str, upper: &str, radix: u32| {
        let t = t.strip_prefix(lower).or_else(|| t.strip_prefix(upper))?;
        t.starts_with(|c: char| c.is_digit(radix))
            .then_some((radix, t))
    };
    let (radix, t) = match prefixed("0x", "0X", 16).or_else(|| prefixed("0b", "0B", 2)) {
        Some(p) => p,
        None if t.starts_with('0') => (8, t),
        None => (10, t),
    };
    let digits = t.find(|c: char| !c.is_digit(radix)).unwrap_or(t.len());
    if digits == 0 {
        return Err(invalid(ty, s));
    }
    let range = || {
        ExecError::new(
            SqlState::NumericValueOutOfRange,
            format!("value \"{s}\" is out of range for type {ty}"),
        )
    };
    let v = u64::from_str_radix(&t[..digits], radix).map_err(|_| range())?;
    let v = if neg { v.wrapping_neg() } else { v };
    let low = v as u32;
    if v == u64::from(low) || v == i64::from(low as i32) as u64 {
        Ok((low, &t[digits..]))
    } else {
        Err(range())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_in_parts_is_the_whole() {
        let b: Vec<u8> = (0..5_000).map(|i| (i * 7 % 256) as u8).collect();
        for style in [ByteaOutput::Hex, ByteaOutput::Escape] {
            for b in [&b[..], &b[..1024], &b[..1025], &[]] {
                let (mut whole, mut parts) = (String::new(), String::new());
                format_bytea(b, style, &mut whole);
                let put = |t: &str| {
                    parts.push_str(t);
                    Ok(())
                };
                bytea_parts(b, style, &mut String::new(), put).unwrap();
                assert_eq!(parts, whole);
            }
        }
    }
}
