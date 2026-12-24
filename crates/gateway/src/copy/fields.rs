//! The values in a line, as `CopyReadAttributesText` and `CopyReadAttributesCSV`
//! (`copyfromparse.c`) read them. A value that stands in the line as it is, is not copied.

use memchr::memchr2;
use pscale_sql::utility::{CopyFormat, CopyOptions};
use pscale_wire::PgError;

use crate::error::Result;
use crate::params::utf8;

/// A value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Field {
    /// It is a null.
    Null,
    /// It stands for its column's default.
    Default,
    /// This part of the line.
    Line(usize, usize),
    /// This part of what was copied.
    Copied(usize, usize),
}

/// The values of the line read last.
#[derive(Debug, Default)]
pub(super) struct Fields {
    pub(super) all: Vec<Field>,
    copied: Vec<u8>,
}

impl Fields {
    /// The text of `field`, one of `line`; `None` for a null.
    pub(super) fn text<'a>(&'a self, field: Field, line: &'a str) -> Result<Option<&'a str>> {
        Ok(match field {
            Field::Null | Field::Default => None,
            Field::Line(from, to) => line.get(from..to),
            Field::Copied(from, to) => Some(utf8(&self.copied[from..to])?),
        })
    }

    /// Reads those of `line`; at most `expected` of them may stand for a default.
    pub(super) fn read(&mut self, line: &str, by: &CopyOptions, expected: usize) -> Result<()> {
        self.all.clear();
        self.copied.clear();
        let line = line.as_bytes();
        match by.format {
            CopyFormat::Csv => self.csv(line, by, expected),
            _ => self.plain(line, by, expected),
        }
    }

    /// Adds the value that `raw` is, unless it is one of the markers.
    fn push(&mut self, raw: &[u8], by: &CopyOptions, expected: usize, quoted: bool, value: Field) {
        let is_default = |d: &String| d.as_bytes() == raw && self.all.len() < expected;
        let field = if !quoted && raw == by.null.as_bytes() {
            Field::Null
        } else if by.default.as_ref().is_some_and(is_default) {
            Field::Default
        } else {
            value
        };
        self.all.push(field);
    }

    fn plain(&mut self, line: &[u8], by: &CopyOptions, expected: usize) -> Result<()> {
        let mut from = 0;
        loop {
            // Without a backslash a value is what stands there.
            let found = memchr2(by.delimiter, b'\\', &line[from..]).map(|n| from + n);
            let end = match found {
                Some(at) if line[at] == b'\\' => {
                    let start = self.copied.len();
                    self.copied.extend_from_slice(&line[from..at]);
                    let (end, raw) = self.unescape(line, at, by.delimiter);
                    let value = Field::Copied(start, self.copied.len());
                    self.push(&line[from..raw], by, expected, false, value);
                    // Bytes written as numbers may be no text, which is said before the line has
                    // too many values.
                    if self.all.last() == Some(&value) {
                        utf8(&self.copied[start..])?;
                    }
                    end
                }
                found => {
                    let end = found.unwrap_or(line.len());
                    let value = Field::Line(from, end);
                    self.push(&line[from..end], by, expected, false, value);
                    end
                }
            };
            if end >= line.len() {
                return Ok(());
            }
            from = end + 1;
        }
    }

    /// Copies the value of `line` from the backslash at `at` on; returns where it ends, and where
    /// what is compared with the markers does.
    fn unescape(&mut self, line: &[u8], mut at: usize, delimiter: u8) -> (usize, usize) {
        while let Some(&c) = line.get(at) {
            if c == delimiter {
                return (at, at);
            }
            at += 1;
            if c != b'\\' {
                let next = memchr2(delimiter, b'\\', &line[at..]).unwrap_or(line.len() - at);
                self.copied.extend_from_slice(&line[at - 1..at + next]);
                at += next;
                continue;
            }
            // One at the end of the line is dropped.
            let Some(&c) = line.get(at) else {
                return (at, at - 1);
            };
            at += 1;
            let mut digits = |most: usize, radix: u32| {
                let mut value = None;
                for _ in 0..most {
                    let digit = line.get(at).and_then(|d| char::from(*d).to_digit(radix));
                    let Some(d) = digit else { break };
                    value = Some(value.unwrap_or(0) * radix + d);
                    at += 1;
                }
                value
            };
            self.copied.push(match c {
                b'0'..=b'7' => {
                    let first = u32::from(c - b'0');
                    let mut value = first;
                    for _ in 0..2 {
                        match digits(1, 8) {
                            Some(d) => value = value * 8 + d,
                            None => break,
                        }
                    }
                    // As the byte that it is cut to.
                    value as u8
                }
                b'x' => digits(2, 16).map_or(b'x', |v| v as u8),
                b'b' => 0x08,
                b'f' => 0x0c,
                b'n' => b'\n',
                b'r' => b'\r',
                b't' => b'\t',
                b'v' => 0x0b,
                c => c,
            });
        }
        (at, at)
    }

    fn csv(&mut self, line: &[u8], by: &CopyOptions, expected: usize) -> Result<()> {
        let mut from = 0;
        loop {
            let found = memchr2(by.delimiter, by.quote, &line[from..]).map(|n| from + n);
            let end = match found {
                Some(at) if line[at] == by.quote => {
                    let start = self.copied.len();
                    let end = self.unquote(line, from, by)?;
                    let value = Field::Copied(start, self.copied.len());
                    self.push(&line[from..end], by, expected, true, value);
                    end
                }
                found => {
                    let end = found.unwrap_or(line.len());
                    let value = Field::Line(from, end);
                    self.push(&line[from..end], by, expected, false, value);
                    end
                }
            };
            if end >= line.len() {
                return Ok(());
            }
            from = end + 1;
        }
    }

    /// Copies the value of `line` at `at`, parts of which are in quotes; returns where it ends.
    fn unquote(&mut self, line: &[u8], mut at: usize, by: &CopyOptions) -> Result<usize> {
        loop {
            let next = memchr2(by.delimiter, by.quote, &line[at..]).map(|n| at + n);
            let end = next.unwrap_or(line.len());
            self.copied.extend_from_slice(&line[at..end]);
            if line.get(end) != Some(&by.quote) {
                return Ok(end);
            }
            at = end + 1;
            loop {
                let Some(next) = memchr2(by.escape, by.quote, &line[at..]) else {
                    let e = "unterminated CSV quoted field";
                    return Err(PgError::error(*b"22P04", e).into());
                };
                self.copied.extend_from_slice(&line[at..at + next]);
                at += next;
                let (c, after) = (line[at], line.get(at + 1).copied());
                at += 1;
                if c == by.escape
                    && let Some(after) = after
                    && (after == by.escape || after == by.quote)
                {
                    self.copied.push(after);
                    at += 1;
                } else if c == by.quote {
                    break;
                } else {
                    self.copied.push(c);
                }
            }
        }
    }
}
