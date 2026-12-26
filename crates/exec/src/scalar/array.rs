//! Arrays as text (`array_in`, `array_out`), and their casts.

use super::cast::{input, parse};
use super::eval::Env;
use super::text::parse_int;
use crate::error::{ExecError, Result, SqlState};
use crate::eval::room::Room;
use crate::types::array::{self, ArrayRef, ArrayWriter, Dim, MAX_DIMS, MAX_ITEMS};
use crate::types::packed;
use crate::types::{Datum, SqlType, TypeKind};

mod print;

pub(crate) use print::item_text;
pub use print::{Printer, output};

/// Whether the scanner takes `b` for space (`scanner_isspace`).
pub(super) const fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0B | 0x0C)
}

/// `22P02`, with what is wrong with the literal.
#[cold]
fn malformed(literal: &[u8], detail: &str) -> ExecError {
    let shown = String::from_utf8_lossy(literal);
    let message = format!("malformed array literal: \"{shown}\"");
    ExecError::new(SqlState::InvalidTextRepresentation, message).with_detail(detail)
}

/// A character where none of its kind may be.
#[cold]
fn unexpected(literal: &[u8], what: char) -> ExecError {
    malformed(literal, &format!("Unexpected \"{what}\" character."))
}

#[cold]
fn too_deep() -> ExecError {
    let message = format!("number of array dimensions exceeds the maximum allowed ({MAX_DIMS})");
    ExecError::new(SqlState::ProgramLimitExceeded, message)
}

/// A part of a literal.
enum Token {
    Open,
    Close,
    Comma,
    /// The bytes of an element in the literal.
    Plain(usize, usize),
    /// An element that the reader's buffer holds without its escapes.
    Unescaped,
    Null,
}

/// Reads array literals whose elements are of one type; its buffers serve
/// one literal after another.
pub(crate) struct Input<'e> {
    element: SqlType,
    env: &'e Env<'e>,
    writer: ArrayWriter<'e>,
    unescaped: Vec<u8>,
    room: Room<'e>,
    /// Whether elements are read with the type's modifier.
    typed: bool,
}

impl<'e> Input<'e> {
    pub(crate) fn new(element: SqlType, env: &'e Env<'e>) -> Input<'e> {
        Input {
            element,
            env,
            writer: ArrayWriter::new(element.kind, env.budget),
            unescaped: Vec::new(),
            room: Room::new(env.budget),
            typed: false,
        }
    }

    /// Reads each element with the type's modifier, as [`input`] does.
    pub(crate) fn typed(self) -> Input<'e> {
        Input {
            typed: true,
            ..self
        }
    }

    /// Appends to `out` the array that `s` reads as.
    pub(crate) fn read(&mut self, s: &[u8], out: &mut Vec<u8>) -> Result<()> {
        let (mut at, mut dims, given) = dimensions(s)?;
        let open = |at: usize, detail| match s.get(at) {
            Some(b'{') => Ok(()),
            _ => Err(malformed(s, detail)),
        };
        if given == 0 {
            open(
                at,
                "Array value must start with \"{\" or dimension information.",
            )?;
        } else {
            if s.get(at) != Some(&b'=') {
                return Err(malformed(s, "Missing \"=\" after array dimensions."));
            }
            at = skip_space(s, at + 1);
            open(at, "Array contents must start with \"{\".")?;
        }
        self.writer.start(out);
        let ndim = self.contents(s, &mut at, &mut dims, given, out)?;
        if skip_space(s, at) < s.len() {
            return Err(malformed(s, "Junk after closing right brace."));
        }
        self.room.grow(out.len() + self.writer.tail(ndim))?;
        self.writer.finish(&dims[..ndim], out);
        Ok(())
    }

    /// `ReadArrayStr`: everything from the first brace to its partner. A
    /// length of -1 in `dims` is not known yet.
    fn contents(
        &mut self,
        s: &[u8],
        at: &mut usize,
        dims: &mut [Dim; MAX_DIMS],
        given: usize,
        out: &mut Vec<u8>,
    ) -> Result<usize> {
        let ragged = || {
            let detail = if given > 0 {
                "Specified array dimensions do not match array contents."
            } else {
                "Multidimensional arrays must have sub-arrays with matching dimensions."
            };
            malformed(s, detail)
        };
        let (mut ndim, mut level) = (given, 0);
        // Whether the number of dimensions is known.
        let mut settled = given > 0;
        let mut counts = [0i32; MAX_DIMS];
        // Whether only a comma or a brace may follow.
        let mut ended = false;
        loop {
            match self.token(s, at)? {
                Token::Open => {
                    if ended {
                        return Err(unexpected(s, '{'));
                    }
                    if level == MAX_DIMS {
                        return Err(too_deep());
                    }
                    counts[level] = 0;
                    level += 1;
                    if level > ndim {
                        if settled {
                            return Err(ragged());
                        }
                        ndim = level;
                    }
                }
                Token::Close => {
                    // The first token opened a level, and the last closes it.
                    if counts[level - 1] > 0 && !ended {
                        return Err(unexpected(s, '}'));
                    }
                    level -= 1;
                    if level > 0 {
                        counts[level - 1] += 1;
                    }
                    if dims[level].len < 0 {
                        dims[level].len = counts[level];
                    } else if counts[level] != dims[level].len {
                        return Err(ragged());
                    }
                    ended = true;
                    if level == 0 {
                        return Ok(ndim);
                    }
                }
                Token::Comma => {
                    if !ended {
                        return Err(unexpected(s, ','));
                    }
                    ended = false;
                }
                token => {
                    if ended {
                        return Err(malformed(s, "Unexpected array element."));
                    }
                    if self.writer.len() >= MAX_ITEMS {
                        return Err(array::too_large(MAX_ITEMS));
                    }
                    match token {
                        Token::Null => self.writer.null(out)?,
                        Token::Plain(from, to) => self.item(&s[from..to], out)?,
                        _ => {
                            let text = std::mem::take(&mut self.unescaped);
                            self.item(&text, out)?;
                            self.unescaped = text;
                        }
                    }
                    self.room.grow(out.len())?;
                    settled = true;
                    if level != ndim {
                        return Err(ragged());
                    }
                    counts[level - 1] += 1;
                    ended = true;
                }
            }
        }
    }

    /// Adds the element that `text` reads as.
    fn item(&mut self, text: &[u8], out: &mut Vec<u8>) -> Result<()> {
        // An escape may stand inside no character, so this borrows.
        let shown = || String::from_utf8_lossy(text);
        match self.element.kind {
            TypeKind::Int4 => {
                let v = parse_int(&shown(), TypeKind::Int4)? as i32;
                out.extend_from_slice(&v.to_le_bytes());
            }
            TypeKind::Int8 => {
                let v = parse_int(&shown(), TypeKind::Int8)?;
                out.extend_from_slice(&v.to_le_bytes());
            }
            TypeKind::Text | TypeKind::Varchar | TypeKind::Bpchar => out.extend_from_slice(text),
            _ if self.typed => packed::pack(&input(&shown(), self.element, self.env)?, out),
            _ => packed::pack(&parse(&shown(), self.element, self.env)?, out),
        }
        self.writer.item(out)
    }

    /// `ReadArrayToken`: the next part of `s` from `at` on.
    fn token(&mut self, s: &[u8], at: &mut usize) -> Result<Token> {
        let ending = || malformed(s, "Unexpected end of input.");
        let quoting = || malformed(s, "Incorrectly quoted array element.");
        *at = skip_space(s, *at);
        let from = *at;
        *at += 1;
        match *s.get(from).ok_or_else(ending)? {
            b'{' => return Ok(Token::Open),
            b'}' => return Ok(Token::Close),
            b',' => return Ok(Token::Comma),
            b'"' => {
                let end = |i: usize| s[i..].iter().position(|b| matches!(b, b'"' | b'\\'));
                let mut i = from + 1;
                let mut escaped = false;
                self.unescaped.clear();
                loop {
                    let stop = i + end(i).ok_or_else(ending)?;
                    if escaped || s[stop] == b'\\' {
                        self.unescaped.extend_from_slice(&s[i..stop]);
                    }
                    i = stop + 1;
                    if s[stop] == b'"' {
                        break;
                    }
                    self.unescaped.push(*s.get(i).ok_or_else(ending)?);
                    escaped = true;
                    i += 1;
                }
                *at = skip_space(s, i);
                return match s.get(*at).ok_or_else(ending)? {
                    b',' | b'{' | b'}' if escaped => Ok(Token::Unescaped),
                    b',' | b'{' | b'}' => Ok(Token::Plain(from + 1, i - 1)),
                    _ => Err(quoting()),
                };
            }
            _ => {}
        }
        // An element without quotes, less the space behind it.
        let (mut i, mut escaped) = (from, false);
        // Where the element ends in `s`, and in the buffer.
        let (mut end, mut kept) = (from, 0);
        self.unescaped.clear();
        loop {
            match *s.get(i).ok_or_else(ending)? {
                b'{' => return Err(unexpected(s, '{')),
                b'"' => return Err(quoting()),
                b',' | b'}' => break,
                b'\\' => {
                    if !escaped {
                        self.unescaped.extend_from_slice(&s[from..i]);
                        escaped = true;
                    }
                    i += 1;
                    self.unescaped.push(*s.get(i).ok_or_else(ending)?);
                    kept = self.unescaped.len();
                }
                b => {
                    if escaped {
                        self.unescaped.push(b);
                    }
                    if !is_space(b) {
                        (end, kept) = (i + 1, self.unescaped.len());
                    }
                }
            }
            i += 1;
        }
        *at = i;
        if escaped {
            self.unescaped.truncate(kept);
            return Ok(Token::Unescaped);
        }
        Ok(match s[from..end].eq_ignore_ascii_case(b"null") {
            true => Token::Null,
            false => Token::Plain(from, end),
        })
    }
}

fn skip_space(s: &[u8], at: usize) -> usize {
    let rest = s.get(at..).unwrap_or_default();
    at + rest.iter().take_while(|b| is_space(**b)).count()
}

/// `ReadArrayDimensions`: the `[1:3][2]` before an array, how many there
/// are, and where what follows them starts.
fn dimensions(s: &[u8]) -> Result<(usize, [Dim; MAX_DIMS], usize)> {
    let mut dims = [Dim { len: -1, lower: 1 }; MAX_DIMS];
    let mut n = 0;
    let mut at = 0;
    loop {
        at = skip_space(s, at);
        if s.get(at) != Some(&b'[') {
            return Ok((at, dims, n));
        }
        if n == MAX_DIMS {
            return Err(too_deep());
        }
        at += 1;
        let missing = || {
            malformed(
                s,
                "\"[\" must introduce explicitly-specified array dimensions.",
            )
        };
        let mut upper = bound(s, &mut at)?.ok_or_else(missing)?;
        let mut lower = 1;
        if s.get(at) == Some(&b':') {
            at += 1;
            lower = upper;
            upper =
                bound(s, &mut at)?.ok_or_else(|| malformed(s, "Missing array dimension value."))?;
        }
        if s.get(at) != Some(&b']') {
            return Err(malformed(s, "Missing \"]\" after array dimensions."));
        }
        at += 1;
        if upper < lower {
            let message = "upper bound cannot be less than lower bound";
            return Err(ExecError::new(SqlState::ArraySubscriptError, message));
        }
        if upper == i32::MAX {
            let message = format!("array upper bound is too large: {upper}");
            return Err(ExecError::new(SqlState::ProgramLimitExceeded, message));
        }
        let len = upper.checked_sub(lower).and_then(|n| n.checked_add(1));
        let len = len.ok_or_else(|| array::too_large(MAX_ITEMS))?;
        dims[n] = Dim { len, lower };
        n += 1;
    }
}

/// `ReadDimensionInt`: a bound, if one starts here. A sign without digits
/// is none.
fn bound(s: &[u8], at: &mut usize) -> Result<Option<i32>> {
    let rest = &s[*at..];
    let sign = usize::from(matches!(rest.first(), Some(b'-' | b'+')));
    let digits = rest[sign..].iter().take_while(|b| b.is_ascii_digit());
    let digits = digits.count();
    if digits == 0 {
        return Ok(None);
    }
    let text = &rest[..sign + digits];
    *at += text.len();
    let value = std::str::from_utf8(text).ok().and_then(|t| t.parse().ok());
    let error = || {
        ExecError::new(
            SqlState::ProgramLimitExceeded,
            "array bound is out of integer range",
        )
    };
    value.map(Some).ok_or_else(error)
}

/// An array with each element `convert`ed to `element` (`array_map`).
pub(super) fn cast(
    d: &Datum,
    element: SqlType,
    env: &Env<'_>,
    convert: fn(&Datum, SqlType, &Env<'_>) -> Result<Datum>,
) -> Result<Datum> {
    let bytes = d.bytes().unwrap_or_default();
    let a = ArrayRef::of(bytes);
    // A `name[]` may hold less of each text.
    let same = a.element() == array::tag(element.kind) && element.typmod < 0;
    if same && element.kind != TypeKind::Name {
        return Ok(d.clone());
    }
    let mut room = Room::new(env.budget);
    let mut out = Vec::new();
    let mut writer = ArrayWriter::new(element.kind, env.budget);
    for v in a.datums() {
        if v.is_null() {
            writer.null(&mut out)?;
            continue;
        }
        packed::pack(&convert(&v, element, env)?, &mut out);
        writer.item(&out)?;
        room.grow(out.len())?;
    }
    let dims: Vec<Dim> = a.dims().collect();
    room.grow(out.len() + writer.tail(dims.len()))?;
    writer.finish(&dims, &mut out);
    Ok(Datum::Array(out.into()))
}
