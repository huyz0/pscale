//! Texts in other encodings (`mbutils.c`). A database here is in UTF-8, and `LATIN1` and
//! `SQL_ASCII` are read and written; Postgres's other encodings are refused.

use super::kernel::{Bytea, Int4, Out, Text};
use super::table;
use crate::error::{ExecError, Result, SqlState};

table! {
    1813 "convert" (b: Bytea, from: Text, to: Text) -> Bytea |out| = convert(b, from, to, out);
    1714 "convert_from" (b: Bytea, from: Text) -> Text |out| = convert(b, from, b"UTF8", out);
    1717 "convert_to" (s: Text, to: Text) -> Bytea |out| = convert(s, b"UTF8", to, out);
    1713 "length" (b: Bytea, of: Text) -> Int4 = length(b, of);
}

#[derive(Clone, Copy, PartialEq)]
enum Encoding {
    Utf8,
    Latin1,
    SqlAscii,
}

/// The names Postgres knows of encodings that are not read here.
const OTHERS: &str = " abc alt big5 euccn eucjis2004 eucjp euckr euctw gb18030 gbk iso885910 \
    iso885913 iso885914 iso885915 iso885916 iso88592 iso88593 iso88594 iso88595 iso88596 iso88597 \
    iso88598 iso88599 johab koi8 koi8r koi8u latin10 latin2 latin3 latin4 latin5 latin6 latin7 \
    latin8 latin9 mskanji muleinternal shiftjis shiftjis2004 sjis tcvn tcvn5712 uhc vscii win \
    win1250 win1251 win1252 win1253 win1254 win1255 win1256 win1257 win1258 win866 win874 win932 \
    win936 win949 win950 windows1250 windows1251 windows1252 windows1253 windows1254 windows1255 \
    windows1256 windows1257 windows1258 windows866 windows874 windows932 windows936 windows949 \
    windows950 ";

impl Encoding {
    /// `pg_char_to_encoding`; `what` it is of, for the message of one that there is not.
    fn named(name: &[u8], what: &str) -> Result<Encoding> {
        if name == b"UTF8" {
            return Ok(Encoding::Utf8);
        }
        // The longest known name is shorter than this.
        let mut key = [0u8; 16];
        let mut n = 0;
        for b in name.iter().filter(|b| b.is_ascii_alphanumeric()) {
            if n < key.len() {
                key[n] = b.to_ascii_lowercase();
            }
            n += 1;
        }
        let shown = || String::from_utf8_lossy(name);
        match key.get(..n) {
            Some(b"utf8" | b"unicode") => Ok(Encoding::Utf8),
            Some(b"latin1" | b"iso88591") => Ok(Encoding::Latin1),
            Some(b"sqlascii") => Ok(Encoding::SqlAscii),
            Some(k)
                if OTHERS
                    .split(' ')
                    .any(|o| !k.is_empty() && o.as_bytes() == k) =>
            {
                Err(ExecError::unsupported(format!(
                    "the encoding \"{}\"",
                    shown()
                )))
            }
            _ => Err(ExecError::new(
                SqlState::InvalidParameterValue,
                format!("invalid {what}encoding name \"{}\"", shown()),
            )),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Encoding::Utf8 => "UTF8",
            Encoding::Latin1 => "LATIN1",
            Encoding::SqlAscii => "SQL_ASCII",
        }
    }

    /// `pg_verify_mbstr`: that `b` is text in this encoding, which has no zero byte.
    fn verify(self, b: &[u8]) -> Result<()> {
        let end = match self {
            Encoding::Utf8 => match std::str::from_utf8(b) {
                Ok(_) => b.len(),
                Err(e) => e.valid_up_to(),
            },
            Encoding::Latin1 | Encoding::SqlAscii => b.len(),
        };
        match memchr::memchr(0, &b[..end]).or((end < b.len()).then_some(end)) {
            None => Ok(()),
            Some(at) => Err(ExecError::new(
                SqlState::CharacterNotInRepertoire,
                format!(
                    "invalid byte sequence for encoding \"{}\": {}",
                    self.name(),
                    self.character(&b[at..])
                ),
            )),
        }
    }

    /// The first character of `b` in hexadecimal, as messages show it.
    fn character(self, b: &[u8]) -> String {
        let n = match (self, b[0]) {
            (Encoding::Utf8, 0xC0..=0xDF) => 2,
            (Encoding::Utf8, 0xE0..=0xEF) => 3,
            (Encoding::Utf8, 0xF0..=0xF7) => 4,
            _ => 1,
        };
        let hex: Vec<String> = b.iter().take(n).map(|b| format!("0x{b:02x}")).collect();
        hex.join(" ")
    }
}

/// `pg_convert`.
fn convert(b: &[u8], from: &[u8], to: &[u8], out: &mut Out<'_>) -> Result<()> {
    let from = Encoding::named(from, "source ")?;
    let to = Encoding::named(to, "destination ")?;
    from.verify(b)?;
    match (from, to) {
        (Encoding::Latin1, Encoding::Utf8) => {
            for run in b.chunk_by(|a, b| a.is_ascii() && b.is_ascii()) {
                match run {
                    [c] if !c.is_ascii() => out.put(&[0xC0 | c >> 6, 0x80 | c & 0x3F])?,
                    _ => out.put(run)?,
                }
            }
            Ok(())
        }
        (Encoding::Utf8, Encoding::Latin1) => {
            let mut rest = b;
            while let Some(at) = rest.iter().position(|c| !c.is_ascii()) {
                out.put(&rest[..at])?;
                rest = &rest[at..];
                let [c @ 0xC2..=0xC3, d, ..] = *rest else {
                    return Err(ExecError::new(
                        SqlState::UntranslatableCharacter,
                        format!(
                            "character with byte sequence {} in encoding \"UTF8\" has no \
                             equivalent in encoding \"LATIN1\"",
                            from.character(rest)
                        ),
                    ));
                };
                out.byte(c << 6 | d & 0x3F)?;
                rest = &rest[2..];
            }
            out.put(rest)
        }
        (_, Encoding::SqlAscii) => out.put(b),
        _ => {
            if from != to {
                to.verify(b)?;
            }
            out.put(b)
        }
    }
}

/// `length_in_encoding`.
fn length(b: &[u8], of: &[u8]) -> Result<i32> {
    let of = Encoding::named(of, "")?;
    of.verify(b)?;
    let n = match of {
        Encoding::Utf8 => b.iter().filter(|c| **c & 0xC0 != 0x80).count(),
        Encoding::Latin1 | Encoding::SqlAscii => b.len(),
    };
    Ok(n as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_encoding_not_read_is_told_from_one_there_is_not() {
        let state = |name: &[u8]| Encoding::named(name, "").map(|_| ()).unwrap_err().state;
        assert_eq!(state(b"EUC_JP"), SqlState::FeatureNotSupported);
        assert_eq!(state(b"win-1252"), SqlState::FeatureNotSupported);
        assert_eq!(state(b"euc"), state(b"nope"));
        assert_ne!(state(b"nope"), SqlState::FeatureNotSupported);
        assert_eq!(state(b"-"), state(b"nope"));
    }
}
