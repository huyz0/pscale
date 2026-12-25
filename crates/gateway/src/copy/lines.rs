//! The lines of what `COPY FROM` reads, as `CopyReadLineText` (`copyfromparse.c`) finds them.

use memchr::memchr3;
use pscale_wire::PgError;

/// How lines end, which the first one says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum End {
    #[default]
    Unknown,
    Newline,
    Return,
    Both,
}

/// The next line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Line {
    /// Its end has not come yet.
    Partial,
    /// It is so long, and the next one begins there.
    Whole(usize, usize),
    /// It is so long, and there is none after it, nor is it one itself if it is empty.
    Last(usize),
}

/// Finds lines.
#[derive(Debug, Default)]
pub(super) struct Lines {
    end: End,
    /// The quote and the escape of CSV.
    csv: Option<(u8, u8)>,
    /// The number of the line that is read.
    pub(super) number: u64,
    /// How far the line that is read was looked through, and what it was in there.
    seen: usize,
    in_quote: bool,
    was_escape: bool,
}

fn bad(message: &'static str, hint: Option<&'static str>) -> PgError {
    let mut e = PgError::error(*b"22P04", message);
    e.hint = hint.map(Into::into);
    e
}

impl Lines {
    /// Those of Postgres's text format, or of CSV with this quote and escape.
    pub(super) fn new(csv: Option<(u8, u8)>) -> Self {
        Lines {
            // One that is the quote too is no escape: a quote in quotes ends them and begins others.
            csv,
            number: 1,
            ..Lines::default()
        }
    }

    /// The first line of `input`, of which all has come if `ended`. Called again with more after
    /// [`Line::Partial`].
    pub(super) fn next(&mut self, input: &[u8], ended: bool) -> Result<Line, PgError> {
        let line = match self.csv {
            None => self.text(input, ended)?,
            Some((quote, escape)) => self.quoted(input, ended, quote, escape)?,
        };
        if line != Line::Partial {
            (self.seen, self.in_quote, self.was_escape) = (0, false, false);
        }
        Ok(line)
    }

    /// The line `next` gave has been handled.
    pub(super) fn pass(&mut self) {
        self.number += 1;
    }

    fn text(&mut self, input: &[u8], ended: bool) -> Result<Line, PgError> {
        let mut at = self.seen;
        while let Some(found) = memchr3(b'\n', b'\r', b'\\', &input[at..]) {
            at += found;
            self.seen = at;
            if input[at] != b'\\' {
                return self.ends(input, at, ended);
            }
            match input.get(at + 1) {
                None if !ended => return Ok(Line::Partial),
                None => return Ok(Line::Last(input.len())),
                Some(b'.') => {
                    if let Some(line) = self.marker(input, at, ended)? {
                        return Ok(line);
                    }
                }
                Some(_) => {}
            }
            at += 2;
        }
        self.seen = at.max(input.len());
        Ok(match ended {
            true => Line::Last(input.len()),
            false => Line::Partial,
        })
    }

    fn quoted(
        &mut self,
        input: &[u8],
        ended: bool,
        quote: u8,
        escape: u8,
    ) -> Result<Line, PgError> {
        let own_escape = (escape != quote).then_some(escape);
        let mut at = self.seen;
        while let Some(&c) = input.get(at) {
            let looks_ahead = matches!(c, b'\\' | b'\r');
            if looks_ahead && at + 1 == input.len() && !ended {
                break;
            }
            // `\.` alone on a line, before the state changes: it is looked at again otherwise.
            if c == b'\\' && at == 0 && input.get(1) == Some(&b'.') {
                match self.marker(input, at, ended)? {
                    Some(Line::Partial) => break,
                    Some(line) => return Ok(line),
                    None => {}
                }
            }
            let is_escape = own_escape == Some(c);
            if self.in_quote && is_escape {
                self.was_escape = !self.was_escape;
            }
            if c == quote && !self.was_escape {
                self.in_quote = !self.in_quote;
            }
            if !is_escape {
                self.was_escape = false;
            }
            if self.in_quote {
                self.number += u64::from(c == self.counted());
            } else if matches!(c, b'\r' | b'\n') {
                self.seen = at;
                return self.ends(input, at, ended);
            }
            at += 1;
            if self.was_escape {
                continue;
            }
            // The rest changes nothing.
            let rest = &input[at..];
            let next = match self.in_quote {
                true => memchr3(quote, escape, self.counted(), rest),
                false => memchr3(quote, b'\n', b'\r', rest),
            };
            at = next.map_or(input.len(), |n| at + n);
        }
        self.seen = at;
        Ok(match ended {
            true => Line::Last(input.len()),
            false => Line::Partial,
        })
    }

    /// What a line in quotes is counted by.
    fn counted(&self) -> u8 {
        match self.end {
            End::Newline => b'\n',
            _ => b'\r',
        }
    }

    /// The line that the `\n` or `\r` at `at` ends.
    fn ends(&mut self, input: &[u8], at: usize, ended: bool) -> Result<Line, PgError> {
        let text = self.csv.is_none();
        if input[at] == b'\n' {
            if matches!(self.end, End::Return | End::Both) {
                return Err(match text {
                    true => bad(
                        "literal newline found in data",
                        Some("Use \"\\n\" to represent newline."),
                    ),
                    false => bad(
                        "unquoted newline found in data",
                        Some("Use quoted CSV field to represent newline."),
                    ),
                });
            }
            self.end = End::Newline;
            return Ok(Line::Whole(at, at + 1));
        }
        let literal = || match text {
            true => bad(
                "literal carriage return found in data",
                Some("Use \"\\r\" to represent carriage return."),
            ),
            false => bad(
                "unquoted carriage return found in data",
                Some("Use quoted CSV field to represent carriage return."),
            ),
        };
        match (self.end, input.get(at + 1)) {
            (End::Newline, _) => Err(literal()),
            (End::Return, _) => Ok(Line::Whole(at, at + 1)),
            (_, None) if !ended => Ok(Line::Partial),
            (_, Some(b'\n')) => {
                self.end = End::Both;
                Ok(Line::Whole(at, at + 2))
            }
            (End::Both, _) => Err(literal()),
            (End::Unknown, _) => {
                self.end = End::Return;
                Ok(Line::Whole(at, at + 1))
            }
        }
    }

    /// What the `\.` at `at` ends; `None` if it is data.
    fn marker(&mut self, input: &[u8], at: usize, ended: bool) -> Result<Option<Line>, PgError> {
        let csv = self.csv.is_some();
        let other = "end-of-copy marker does not match previous newline style";
        let refuse = |e| if csv { Ok(None) } else { Err(bad(e, None)) };
        let mut after = at + 2;
        // Past the end of the input Postgres reads a zero.
        let byte = |i: usize| match input.get(i) {
            Some(b) => Some(*b),
            None => ended.then_some(0),
        };
        if self.end == End::Both {
            match byte(after) {
                None => return Ok(Some(Line::Partial)),
                Some(b'\r') => after += 1,
                Some(b'\n') => return refuse(other),
                Some(_) => return refuse("end-of-copy marker corrupt"),
            }
        }
        let expected = match (byte(after), self.end) {
            (None, _) => return Ok(Some(Line::Partial)),
            (Some(b'\n'), end) => end != End::Return,
            (Some(b'\r'), end) => matches!(end, End::Return | End::Unknown),
            (Some(_), _) => return refuse("end-of-copy marker corrupt"),
        };
        match expected {
            true => Ok(Some(Line::Last(at))),
            false => Err(bad(other, None)),
        }
    }
}
