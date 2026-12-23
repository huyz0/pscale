//! What the text of a time and its template have next: numbers, words,
//! spaces and signs.

use super::date_keys::DateKey;
use super::{Case, Keyword, Marks, Part, is_space};
use crate::error::{ExecError, Result, SqlState};
use crate::scalar::dt_parse::strtol;

/// The name of a keyword as the template has it.
#[derive(Clone, Copy)]
pub(super) struct Name<'a>(pub &'a Keyword<DateKey>, pub Marks);

impl std::fmt::Display for Name<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.1.case {
            Case::Lower => f.write_str(&self.0.name.to_ascii_lowercase()),
            _ => f.write_str(self.0.name),
        }
    }
}

#[cold]
fn bad(message: String, detail: impl Into<Box<str>>) -> ExecError {
    ExecError::new(SqlState::InvalidDatetimeFormat, message).with_detail(detail)
}

#[cold]
pub(super) fn invalid(value: &[u8], name: Name<'_>, detail: impl Into<Box<str>>) -> ExecError {
    // A character may begin at the last byte that was read.
    let value: String = value.utf8_chunks().map(|c| c.valid()).collect();
    bad(format!("invalid value \"{value}\" for \"{name}\""), detail)
}

const FIXED_WIDTH: &str =
    "If your source string is not fixed-width, try using the \"FM\" modifier.";

/// `from_char_set_int`: a field given twice must agree, but after 0.
pub(super) fn set(field: &mut i32, v: i32, name: Name<'_>) -> Result<()> {
    if *field != 0 && *field != v {
        return Err(bad(
            format!("conflicting values for \"{name}\" field in formatting string"),
            "This value contradicts a previous setting for the same field type.",
        ));
    }
    *field = v;
    Ok(())
}

/// The bytes of the character that `s` starts with.
fn char_len(s: &[u8]) -> usize {
    let n = match s.first() {
        None => 0,
        Some(..0x80) => 1,
        Some(..0xe0) => 2,
        Some(..0xf0) => 3,
        Some(_) => 4,
    };
    n.min(s.len())
}

pub(super) fn spaces(s: &[u8]) -> usize {
    s.iter().take_while(|&&b| is_space(b)).count()
}

/// The rest of the text, and the place in the template.
pub(super) struct Reader<'a> {
    pub text: &'a [u8],
    pub at: usize,
    pub parts: &'a [Part<DateKey>],
    pub part: usize,
    /// Characters skipped that the template has none for.
    pub extra: i32,
}

impl<'a> Reader<'a> {
    pub(super) fn rest(&self) -> &'a [u8] {
        &self.text[self.at..]
    }

    pub(super) fn skip_spaces(&mut self) {
        let n = spaces(self.rest());
        self.at += n;
        self.extra = self.extra.saturating_add(n as i32);
    }

    pub(super) fn skip_char(&mut self) {
        self.at += char_len(self.rest());
    }

    /// Skips `c` if it is next.
    pub(super) fn takes(&mut self, c: char) -> bool {
        let is = self
            .rest()
            .starts_with(c.encode_utf8(&mut [0; 4]).as_bytes());
        self.at += if is { c.len_utf8() } else { 0 };
        is
    }

    /// `SKIP_THth`.
    pub(super) fn skip_ending(&mut self, marks: Marks) {
        if marks.ordinal.is_some() {
            self.skip_char();
            self.skip_char();
        }
    }

    /// `is_next_separator`: whether a number here ends where its digits
    /// do, because the template goes on with none.
    fn ends_itself(&self, marks: Marks) -> bool {
        marks.ordinal.is_some()
            || match self.parts.get(self.part + 1) {
                None => true,
                Some(Part::Key(k, _)) => !k.key.is_digit(),
                Some(p) => !p.text().is_some_and(|c| c.is_ascii_digit()),
            }
    }

    /// The number here, if it has `len` digits and no sign, which is what
    /// it is by any template.
    #[inline]
    fn exact(&self, len: usize) -> Option<i32> {
        let (field, more) = self.rest().split_at_checked(len)?;
        if len > 9 || more.first().is_some_and(u8::is_ascii_digit) {
            return None;
        }
        field.iter().try_fold(0, |v, b| {
            b.is_ascii_digit().then(|| v * 10 + i32::from(b - b'0'))
        })
    }

    /// `from_char_parse_int_len`: a number of `len` digits, and how many
    /// bytes it took.
    pub(super) fn int(&mut self, len: usize, name: Name<'_>) -> Result<(i32, usize)> {
        let from = self.at;
        if let Some(v) = self.exact(len) {
            self.at += len;
            return Ok((v, len));
        }
        let start = from + spaces(self.rest());
        let field = &self.text[start..];
        let field = &field[..len.min(field.len())];
        let (v, range);
        if name.1.fill || self.ends_itself(name.1) {
            let read;
            (v, read, range) = strtol(&self.text[start..]);
            self.at = if read == 0 { from } else { start + read };
        } else {
            let left = self.text.len() - start;
            if left < len {
                return Err(bad(
                    format!("source string too short for \"{name}\" formatting field"),
                    format!("Field requires {len} characters, but only {left} remain."),
                )
                .with_hint(FIXED_WIDTH));
            }
            // `strtol` passes over spaces, though none are left here.
            let used;
            (v, used, range) = strtol(field);
            if used > 0 && used < len {
                let detail =
                    format!("Field requires {len} characters, but only {used} could be parsed.");
                return Err(invalid(field, name, detail).with_hint(FIXED_WIDTH));
            }
            self.at = start + used;
        }
        if self.at == from {
            return Err(invalid(field, name, "Value must be an integer."));
        }
        match i32::try_from(v) {
            Ok(v) if !range => Ok((v, self.at - from)),
            _ => Err(ExecError::new(
                SqlState::DatetimeFieldOverflow,
                format!("value for \"{name}\" in source string is out of range"),
            )
            .with_detail("Value must be in the range -2147483648 to 2147483647.")),
        }
    }

    /// The same into a field.
    pub(super) fn int_to(&mut self, field: &mut i32, len: usize, name: Name<'_>) -> Result<usize> {
        let (v, used) = self.int(len, name)?;
        set(field, v, name)?;
        Ok(used)
    }

    /// `from_char_seq_search`: which of the words is next, in any case.
    #[inline(never)]
    pub(super) fn word<'w>(
        &mut self,
        words: impl IntoIterator<Item = &'w str>,
        name: Name<'_>,
    ) -> Result<usize> {
        let rest = self.rest();
        let found = words.into_iter().enumerate().find(|(_, w)| {
            rest.get(..w.len())
                .is_some_and(|r| r.eq_ignore_ascii_case(w.as_bytes()))
        });
        if let Some((i, w)) = found {
            self.at += w.len();
            return Ok(i);
        }
        let end = rest
            .iter()
            .position(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c));
        Err(invalid(
            &rest[..end.unwrap_or(rest.len())],
            name,
            "The given value did not match any of the allowed values for this field.",
        ))
    }

    /// The sign of an offset, which may have been skipped as a separator.
    pub(super) fn sign(&mut self) -> i32 {
        match self.rest().first() {
            Some(b @ (b'+' | b'-' | b' ')) => {
                self.at += 1;
                if *b == b'-' { -1 } else { 1 }
            }
            _ if self.extra > 0 && self.at > 0 && self.text[self.at - 1] == b'-' => -1,
            _ => 1,
        }
    }
}
