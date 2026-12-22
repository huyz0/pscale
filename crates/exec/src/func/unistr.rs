//! `unistr`: Unicode escapes in a text.

use super::kernel::Out;
use crate::error::{ExecError, Result, SqlState};

/// `\XXXX`, `\+XXXXXX`, `\uXXXX` and `\UXXXXXXXX` as characters, pairs of
/// surrogates as one.
pub(super) fn unistr(mut s: &[u8], out: &mut Out<'_>) -> Result<()> {
    let syntax = |m: String| ExecError::new(SqlState::InvalidParameterValue, m);
    let pair = || ExecError::new(SqlState::SyntaxError, "invalid Unicode surrogate pair");
    let mut first: Option<u32> = None;
    while let Some((&b, rest)) = s.split_first() {
        if b != b'\\' {
            if first.is_some() {
                return Err(pair());
            }
            out.byte(b)?;
            s = rest;
            continue;
        }
        if let [b'\\', tail @ ..] = rest {
            if first.is_some() {
                return Err(pair());
            }
            out.byte(b'\\')?;
            s = tail;
            continue;
        }
        let forms: [(&[u8], usize); 4] = [(b"", 4), (b"u", 4), (b"+", 6), (b"U", 8)];
        let read = forms.iter().find_map(|&(mark, n)| {
            let digits = rest.strip_prefix(mark)?.get(..n)?;
            let text = std::str::from_utf8(digits).ok()?;
            if !digits.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            Some((u32::from_str_radix(text, 16).ok()?, mark.len() + n))
        });
        let Some((code, len)) = read else {
            return Err(
                ExecError::new(SqlState::SyntaxError, "invalid Unicode escape").with_hint(
                    "Unicode escapes must be \\XXXX, \\+XXXXXX, \\uXXXX, or \\UXXXXXXXX.",
                ),
            );
        };
        s = &rest[len..];
        if code == 0 || code > 0x10_FFFF {
            return Err(syntax(format!("invalid Unicode code point: {code:04X}")));
        }
        match (first.take(), code) {
            (Some(high), 0xDC00..=0xDFFF) => {
                let c = 0x1_0000 + ((high & 0x3FF) << 10) + (code & 0x3FF);
                out.char(char::from_u32(c).ok_or_else(pair)?)?;
            }
            (None, 0xD800..=0xDBFF) => first = Some(code),
            (None, _) => out.char(char::from_u32(code).ok_or_else(pair)?)?,
            _ => return Err(pair()),
        }
    }
    if first.is_some() {
        return Err(pair());
    }
    Ok(())
}
