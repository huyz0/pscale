//! The tokens of a JSON text, with Postgres's errors (`jsonapi.c`).

use crate::error::{ExecError, Result, SqlState};

/// A token's type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Token {
    String,
    Number,
    True,
    False,
    Null,
    ObjectStart,
    ObjectEnd,
    ArrayStart,
    ArrayEnd,
    Comma,
    Colon,
    End,
}

/// Reads a text token by token.
pub(crate) struct Lexer<'a> {
    input: &'a [u8],
    /// The token read last, which starts and ends here.
    pub(crate) token: Token,
    pub(crate) start: usize,
    pub(crate) end: usize,
    line: usize,
    line_start: usize,
    /// Whether the escapes in strings are resolved, and so checked.
    resolve: bool,
    /// The string read last, if it has escapes and they are resolved.
    text: Vec<u8>,
    escaped: bool,
}

/// `JSON_ALPHANUMERIC_CHAR`: what a wrong word is shown with.
fn is_word(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80
}

/// The bytes of a string that need a look: a quote, a backslash, or a
/// control character.
#[inline]
fn is_special(c: u8) -> bool {
    c == b'"' || c == b'\\' || c < 0x20
}

/// The high bit of the first byte of `w` that [`is_special`]; of those
/// after it, maybe others'. None at all without one.
#[inline]
fn special(w: u64) -> u64 {
    const ONES: u64 = u64::MAX / 255;
    // Of each byte less than `n`, and of none before the first such.
    let below = |w: u64, n: u64| w.wrapping_sub(ONES * n) & !w;
    let quote = below(w ^ (ONES * u64::from(b'"')), 1);
    let slash = below(w ^ (ONES * u64::from(b'\\')), 1);
    (quote | slash | below(w, 0x20)) & (ONES << 7)
}

/// How many bytes of `b` come before the first that [`is_special`].
#[inline]
pub(super) fn plain(b: &[u8]) -> usize {
    let (words, rest) = b.as_chunks::<8>();
    for (i, w) in words.iter().enumerate() {
        let found = special(u64::from_le_bytes(*w));
        if found != 0 {
            return 8 * i + found.trailing_zeros() as usize / 8;
        }
    }
    let n = rest.iter().take_while(|c| !is_special(**c)).count();
    b.len() - rest.len() + n
}

/// Whether no byte of a string [`is_special`].
#[inline]
pub(super) fn is_plain(b: &[u8]) -> bool {
    let word = |b: &[u8; 8]| special(u64::from_le_bytes(*b));
    match b.last_chunk::<8>() {
        // The last word overlaps the one before it.
        Some(last) => {
            b.as_chunks::<8>()
                .0
                .iter()
                .fold(word(last), |f, w| f | word(w))
                == 0
        }
        None => !b.iter().any(|c| is_special(*c)),
    }
}

/// The tokens of one byte.
const MARKS: [Option<Token>; 256] = {
    let mut t = [None; 256];
    t[b'{' as usize] = Some(Token::ObjectStart);
    t[b'}' as usize] = Some(Token::ObjectEnd);
    t[b'[' as usize] = Some(Token::ArrayStart);
    t[b']' as usize] = Some(Token::ArrayEnd);
    t[b',' as usize] = Some(Token::Comma);
    t[b':' as usize] = Some(Token::Colon);
    t
};

impl<'a> Lexer<'a> {
    pub(crate) fn new(input: &'a [u8], resolve: bool) -> Lexer<'a> {
        Lexer {
            input,
            // Any but the end, which nothing follows.
            token: Token::Comma,
            start: 0,
            end: 0,
            line: 1,
            line_start: 0,
            resolve,
            text: Vec::new(),
            escaped: false,
        }
    }

    /// The token's own bytes.
    #[inline]
    pub(crate) fn bytes(&self) -> &'a [u8] {
        &self.input[self.start..self.end]
    }

    /// The string read last, if its escapes were resolved; without any it is
    /// a part of the text.
    #[inline]
    pub(crate) fn string(&self) -> std::result::Result<&'a [u8], &[u8]> {
        match self.escaped {
            true => Err(&self.text),
            false => Ok(&self.input[self.start + 1..self.end - 1]),
        }
    }

    /// Reads the next token.
    #[inline(always)]
    pub(crate) fn next(&mut self) -> Result<()> {
        let mut s = self.end;
        // Most tokens have one blank before them, or none.
        s += usize::from(self.input.get(s) == Some(&b' '));
        if let Some(&c) = self.input.get(s)
            && let Some(token) = MARKS[usize::from(c)]
        {
            self.start = s;
            self.end = s + 1;
            self.token = token;
            return Ok(());
        }
        self.next_after(s)
    }

    /// The same from `s`, before which one blank at most was left out.
    fn next_after(&mut self, mut s: usize) -> Result<()> {
        while let Some(c @ (b' ' | b'\t' | b'\n' | b'\r')) = self.input.get(s) {
            s += 1;
            if *c == b'\n' {
                self.line += 1;
                self.line_start = s;
            }
        }
        self.start = s;
        self.end = s;
        let Some(&c) = self.input.get(s) else {
            self.token = Token::End;
            return Ok(());
        };
        match c {
            b'"' => self.lex_string(),
            b'-' | b'0'..=b'9' => self.lex_number(),
            _ => match MARKS[usize::from(c)] {
                Some(mark) => {
                    self.token = mark;
                    self.end = s + 1;
                    Ok(())
                }
                None => self.lex_word(),
            },
        }
    }

    fn lex_word(&mut self) -> Result<()> {
        let rest = &self.input[self.start..];
        let len = rest.iter().take_while(|c| is_word(**c)).count();
        // One character that begins no token is shown alone.
        self.end = self.start + len.max(1);
        self.token = match &rest[..len] {
            b"true" => Token::True,
            b"false" => Token::False,
            b"null" => Token::Null,
            // The type is still that of the token before.
            _ => return Err(self.invalid_token()),
        };
        Ok(())
    }

    #[inline]
    fn lex_number(&mut self) -> Result<()> {
        let b = self.input;
        let digits =
            |from: usize| from + b[from..].iter().take_while(|c| c.is_ascii_digit()).count();
        let mut s = self.start + usize::from(b[self.start] == b'-');
        let int = digits(s);
        // A zero stands alone.
        let mut ok = int > s;
        s = if b.get(s) == Some(&b'0') { s + 1 } else { int };
        if b.get(s) == Some(&b'.') {
            let end = digits(s + 1);
            ok &= end > s + 1;
            s = end;
        }
        if let Some(b'e' | b'E') = b.get(s) {
            s += 1;
            s += usize::from(matches!(b.get(s), Some(b'+' | b'-')));
            let end = digits(s);
            ok &= end > s;
            s = end;
        }
        let more = b[s..].iter().take_while(|c| is_word(**c)).count();
        self.end = s + more;
        if !ok || more > 0 {
            return Err(self.invalid_token());
        }
        self.token = Token::Number;
        Ok(())
    }

    #[inline]
    fn lex_string(&mut self) -> Result<()> {
        let from = self.start + 1;
        let at = from + plain(&self.input[from..]);
        self.escaped = false;
        if self.input.get(at) == Some(&b'"') {
            self.end = at + 1;
            self.token = Token::String;
            return Ok(());
        }
        self.lex_escaped(from, at)
    }

    /// A string whose bytes from `from` to `at` are plain.
    fn lex_escaped(&mut self, mut from: usize, mut at: usize) -> Result<()> {
        self.text.clear();
        self.escaped = self.resolve;
        // The first half of a surrogate pair.
        let mut high: Option<u32> = None;
        let low = "Unicode low surrogate must follow a high surrogate.";
        loop {
            if self.resolve {
                self.text.extend_from_slice(&self.input[from..at]);
            }
            if at > from && high.is_some() {
                return Err(self.at_char(from, low));
            }
            match self.input.get(at) {
                None => return Err(self.cut_short(at)),
                Some(b'"') => break,
                Some(b'\\') => {}
                Some(&c) => {
                    self.end = at;
                    let what = format!("Character with value 0x{c:02x} must be escaped.");
                    return Err(self.error(what));
                }
            }
            at += 1;
            let Some(&c) = self.input.get(at) else {
                return Err(self.cut_short(at));
            };
            if c == b'u' {
                let code = self.hex(&mut at)?;
                if self.resolve {
                    high = self.unicode(code, high, at)?;
                }
            } else {
                if high.is_some() {
                    return Err(self.at_char(at, low));
                }
                let c = match c {
                    b'"' | b'\\' | b'/' => c,
                    b'b' => 8,
                    b'f' => 12,
                    b'n' => b'\n',
                    b'r' => b'\r',
                    b't' => b'\t',
                    _ => {
                        self.start = at;
                        self.end_after(at);
                        let shown = self.shown();
                        return Err(
                            self.error(format!("Escape sequence \"\\{shown}\" is invalid."))
                        );
                    }
                };
                if self.resolve {
                    self.text.push(c);
                }
            }
            from = at + 1;
            at = from + plain(&self.input[from..]);
        }
        if high.is_some() {
            self.end = at + 1;
            return Err(self.error(low));
        }
        self.end = at + 1;
        self.token = Token::String;
        Ok(())
    }

    /// The four digits behind the `u` at `at`, which is moved to the last.
    fn hex(&mut self, at: &mut usize) -> Result<u32> {
        let mut code = 0;
        for _ in 0..4 {
            *at += 1;
            let Some(&c) = self.input.get(*at) else {
                return Err(self.cut_short(*at));
            };
            let Some(d) = char::from(c).to_digit(16) else {
                let what = "\"\\u\" must be followed by four hexadecimal digits.";
                return Err(self.at_char(*at, what));
            };
            code = 16 * code + d;
        }
        Ok(code)
    }

    /// Appends the character of a code whose last digit is at `at`, or
    /// returns the first half of one.
    fn unicode(&mut self, code: u32, high: Option<u32>, at: usize) -> Result<Option<u32>> {
        let low = "Unicode low surrogate must follow a high surrogate.";
        let code = match (code, high) {
            (0xD800..=0xDBFF, None) => return Ok(Some(code)),
            (0xD800..=0xDBFF, Some(_)) => {
                let what = "Unicode high surrogate must not follow a high surrogate.";
                return Err(self.at_char(at, what));
            }
            (0xDC00..=0xDFFF, Some(high)) => 0x10000 + ((high & 0x3FF) << 10) + (code & 0x3FF),
            (0xDC00..=0xDFFF, None) | (_, Some(_)) => return Err(self.at_char(at, low)),
            (0, None) => {
                self.end_after(at);
                let mut e = self.error("\\u0000 cannot be converted to text.");
                e.state = SqlState::UntranslatableCharacter;
                e.message = "unsupported Unicode escape sequence".into();
                return Err(e);
            }
            _ => code,
        };
        let c = char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER);
        self.text
            .extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
        Ok(None)
    }

    /// The token ends behind the character at `at`.
    fn end_after(&mut self, at: usize) {
        let rest = &self.input[at + 1..];
        let more = rest.iter().take_while(|c| **c & 0xC0 == 0x80).count();
        self.end = at + 1 + more;
    }

    /// An error at the character at `at`.
    #[cold]
    fn at_char(&mut self, at: usize, what: &str) -> ExecError {
        self.end_after(at);
        self.error(what)
    }

    /// The text ends in a string.
    #[cold]
    fn cut_short(&mut self, at: usize) -> ExecError {
        self.end = at;
        self.invalid_token()
    }

    #[cold]
    fn invalid_token(&self) -> ExecError {
        self.error(format!("Token \"{}\" is invalid.", self.shown()))
    }

    /// The token as errors show it.
    fn shown(&self) -> String {
        String::from_utf8_lossy(self.bytes()).into_owned()
    }

    /// `report_parse_error`: the token where another was expected.
    #[cold]
    pub(crate) fn unexpected(&self, expected: &str) -> ExecError {
        if self.token == Token::End {
            return self.error("The input string ended unexpectedly.");
        }
        self.error(format!(
            "Expected {expected}, but found \"{}\".",
            self.shown()
        ))
    }

    /// `json_errsave_error`, with the line up to the token's end.
    #[cold]
    pub(crate) fn error(&self, detail: impl Into<Box<str>>) -> ExecError {
        let line = &self.input[self.line_start..self.end.max(self.line_start)];
        let mut from = 0;
        while line.len() - from >= 50 {
            let char_len = line[from + 1..].iter().take_while(|c| **c & 0xC0 == 0x80);
            from += 1 + char_len.count();
        }
        if from <= 3 {
            from = 0;
        }
        let before = if from > 0 { "..." } else { "" };
        let more = self.token != Token::End
            && !matches!(self.input.get(self.end), None | Some(b'\n' | b'\r'));
        let after = if more { "..." } else { "" };
        let shown = String::from_utf8_lossy(&line[from..]);
        ExecError::new(
            SqlState::InvalidTextRepresentation,
            "invalid input syntax for type json",
        )
        .with_detail(detail)
        .with_context(format!(
            "JSON data, line {}: {before}{shown}{after}",
            self.line
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::{is_plain, is_special, plain};

    #[test]
    fn plain_bytes_end_at_the_first_that_needs_a_look() {
        for c in 0..=255 {
            for at in 0..20 {
                // Behind it stand others, which must not be found first.
                for (before, behind) in [(b'a', b'"'), (0xFF, 0), (0x20, b'\\'), (0x7F, b'a')] {
                    let mut b = [before; 24];
                    b[at..].fill(behind);
                    b[at] = c;
                    let first = b.iter().position(|c| is_special(*c)).unwrap_or(24);
                    assert_eq!(plain(&b), first, "{c} at {at}");
                    for from in 0..24 {
                        let any = b[from..].iter().any(|c| is_special(*c));
                        assert_eq!(is_plain(&b[from..]), !any, "{c} at {at} from {from}");
                    }
                }
            }
        }
    }
}
