//! The words of a `jsonpath` (`jsonpath_scan.l`).

use crate::error::{ExecError, Result, SqlState};

/// What a word is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tok {
    /// The end of the text.
    End,
    /// `(`, `.`, `+` and other single characters.
    Char(u8),
    And,
    Or,
    /// `!`
    Not,
    /// `**`
    Any,
    Less,
    LessEqual,
    Equal,
    NotEqual,
    GreaterEqual,
    Greater,
    /// `$name` or `$"name"`
    Variable,
    String,
    Int,
    Numeric,
    /// A name that is no keyword.
    Name,
    Word(Word),
}

/// The keywords, each of which is a name too where a key is asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Word {
    Is,
    To,
    Lax,
    Flag,
    Last,
    Null,
    True,
    With,
    False,
    Exists,
    Starts,
    Strict,
    Unknown,
    LikeRegex,
    Abs,
    Date,
    Size,
    Time,
    Type,
    Floor,
    Bigint,
    Double,
    Number,
    String,
    Boolean,
    Ceiling,
    Decimal,
    Integer,
    TimeTz,
    Datetime,
    KeyValue,
    Timestamp,
    TimestampTz,
}

/// Every keyword; `null`, `true` and `false` are ones in lower case only.
const WORDS: [(&str, Word); 33] = [
    ("is", Word::Is),
    ("to", Word::To),
    ("lax", Word::Lax),
    ("flag", Word::Flag),
    ("last", Word::Last),
    ("null", Word::Null),
    ("true", Word::True),
    ("with", Word::With),
    ("false", Word::False),
    ("exists", Word::Exists),
    ("starts", Word::Starts),
    ("strict", Word::Strict),
    ("unknown", Word::Unknown),
    ("like_regex", Word::LikeRegex),
    ("abs", Word::Abs),
    ("date", Word::Date),
    ("size", Word::Size),
    ("time", Word::Time),
    ("type", Word::Type),
    ("floor", Word::Floor),
    ("bigint", Word::Bigint),
    ("double", Word::Double),
    ("number", Word::Number),
    ("string", Word::String),
    ("boolean", Word::Boolean),
    ("ceiling", Word::Ceiling),
    ("decimal", Word::Decimal),
    ("integer", Word::Integer),
    ("time_tz", Word::TimeTz),
    ("datetime", Word::Datetime),
    ("keyvalue", Word::KeyValue),
    ("timestamp", Word::Timestamp),
    ("timestamp_tz", Word::TimestampTz),
];

/// The lengths of keywords, a bit each.
const LENGTHS: u32 = {
    let (mut lengths, mut i) = (0, 0);
    while i < WORDS.len() {
        lengths |= 1 << WORDS[i].0.len();
        i += 1;
    }
    lengths
};

fn keyword(name: &[u8]) -> Option<Word> {
    if name.len() >= 32 || LENGTHS & 1 << name.len() == 0 {
        return None;
    }
    let (known, word) = WORDS.iter().find(|(known, _)| {
        let known = known.as_bytes();
        known.len() == name.len()
            && known[0] == name[0].to_ascii_lowercase()
            && known.eq_ignore_ascii_case(name)
    })?;
    let cased = matches!(word, Word::Null | Word::True | Word::False);
    (!cased || known.as_bytes() == name).then_some(*word)
}

/// Reads one word after another.
pub(super) struct Lexer<'a> {
    pub(super) text: &'a [u8],
    at: usize,
    /// The word read last.
    pub(super) tok: Tok,
    /// What Postgres shows of it in an error: not always all of it.
    shown: (usize, usize),
    /// What a string or a name says, or a number's digits.
    pub(super) value: Vec<u8>,
}

const BLANK: u8 = 1;
/// What a name goes on with.
const OTHER: u8 = 2;

const CLASS: [u8; 256] = {
    let mut t = [OTHER; 256];
    let (mut i, blanks) = (0, b" \t\n\r\x0c");
    while i < blanks.len() {
        t[blanks[i] as usize] = BLANK;
        i += 1;
    }
    let (mut i, special) = (0, b"?%$.[]{}()|&!=<>@#,*:-+/\\\"");
    while i < special.len() {
        t[special[i] as usize] = 0;
        i += 1;
    }
    t
};

#[inline]
fn is_blank(b: u8) -> bool {
    CLASS[usize::from(b)] == BLANK
}

#[inline]
fn is_other(b: u8) -> bool {
    CLASS[usize::from(b)] == OTHER
}

/// How many bytes at the start of `s` are so.
#[inline]
fn run(s: &[u8], is: impl Fn(u8) -> bool) -> usize {
    s.iter().take_while(|b| is(**b)).count()
}

/// The length of the digits at the start of `s`, with an `_` between any two.
fn digits(s: &[u8], is: impl Fn(&u8) -> bool) -> usize {
    let mut n = 0;
    loop {
        match (s.get(n), s.get(n + 1)) {
            (Some(d), _) if is(d) => n += 1,
            (Some(b'_'), Some(d)) if n > 0 && is(d) => n += 2,
            _ => return n,
        }
    }
}

/// What a number at the start of a text turns out to be.
enum Number {
    Int,
    Numeric,
    /// `1e+`
    Unfinished,
    /// `1a`
    Junk,
}

/// The longest number there is at the start of `s`, if any is.
fn number(s: &[u8]) -> Option<(usize, Number)> {
    let int = match s {
        [b'0', ..] => 1,
        _ => digits(s, u8::is_ascii_digit),
    };
    let based = |is: fn(&u8) -> bool| match digits(&s[2..], is) {
        0 => None,
        n => Some((2 + n, Number::Int)),
    };
    let based = match s {
        [b'0', b'x' | b'X', ..] => based(u8::is_ascii_hexdigit),
        [b'0', b'o' | b'O', ..] => based(|d| matches!(d, b'0'..=b'7')),
        [b'0', b'b' | b'B', ..] => based(|d| matches!(d, b'0' | b'1')),
        _ => None,
    };
    if based.is_some() {
        return based;
    }
    let fraction = match s.get(int) {
        Some(b'.') => digits(&s[int + 1..], u8::is_ascii_digit),
        _ => 0,
    };
    let (mut len, mut kind) = match s.get(int) {
        Some(b'.') if int + fraction > 0 => (int + 1 + fraction, Number::Numeric),
        _ if int > 0 => (int, Number::Int),
        _ => return None,
    };
    if let Some(b'e' | b'E') = s.get(len) {
        let sign = usize::from(matches!(s.get(len + 1), Some(b'+' | b'-')));
        match digits(&s[len + 1 + sign..], u8::is_ascii_digit) {
            0 if sign == 1 => return Some((len + 2, Number::Unfinished)),
            0 => {}
            n => (len, kind) = (len + 1 + sign + n, Number::Numeric),
        }
    }
    match s.get(len) {
        Some(b) if is_other(*b) => Some((len + 1, Number::Junk)),
        _ => Some((len, kind)),
    }
}

/// `22P02`, or another, with the type's name.
pub(super) fn invalid(state: SqlState, detail: impl Into<Box<str>>) -> ExecError {
    ExecError::new(state, "invalid input syntax for type jsonpath").with_detail(detail)
}

impl<'a> Lexer<'a> {
    /// One that reads `text` and keeps values in `value`.
    pub(super) fn new(text: &'a [u8], value: Vec<u8>) -> Lexer<'a> {
        Lexer {
            text,
            at: 0,
            tok: Tok::End,
            shown: (0, 0),
            value,
        }
    }

    /// `jsonpath_yyerror`: an error at the word read last.
    #[cold]
    pub(super) fn error(&self, message: &str) -> ExecError {
        let (from, to) = self.shown;
        // Postgres may show only the first byte of the last character, which
        // is left out here.
        let shown = self.text[from..to].utf8_chunks().next();
        let message = match shown.map_or("", |c| c.valid()) {
            "" => format!("{message} at end of jsonpath input"),
            shown => format!("{message} at or near \"{shown}\" of jsonpath input"),
        };
        ExecError::new(SqlState::SyntaxError, message)
    }

    #[cold]
    fn fail<T>(&mut self, from: usize, to: usize, message: &str) -> Result<T> {
        self.shown = (from, to);
        Err(self.error(message))
    }

    /// Goes to the next word.
    pub(super) fn next(&mut self) -> Result<()> {
        while !self.word()? {}
        Ok(())
    }

    /// Reads a word, unless it is one that Postgres forgets.
    fn word(&mut self) -> Result<bool> {
        loop {
            self.at += run(&self.text[self.at..], is_blank);
            if !self.text[self.at..].starts_with(b"/*") {
                break;
            }
            self.comment()?;
        }
        let (from, rest) = (self.at, &self.text[self.at..]);
        let name = run(rest, is_other);
        // A name that goes on where a number would end is a name.
        if let [b'0'..=b'9' | b'.', ..] = rest
            && let Some((len, kind)) = number(rest).filter(|(len, _)| *len >= name)
        {
            self.at += len;
            self.shown = (from, self.at);
            self.tok = match kind {
                Number::Int => Tok::Int,
                Number::Numeric => Tok::Numeric,
                Number::Unfinished => return Err(self.error("invalid numeric literal")),
                Number::Junk => return Err(self.error("trailing junk after numeric literal")),
            };
            self.value.clear();
            self.value.extend_from_slice(&rest[..len]);
            return Ok(true);
        }
        let (len, tok) = match rest {
            [] => (0, Tok::End),
            [b'&', b'&', ..] => (2, Tok::And),
            [b'|', b'|', ..] => (2, Tok::Or),
            [b'*', b'*', ..] => (2, Tok::Any),
            [b'<', b'=', ..] => (2, Tok::LessEqual),
            [b'<', b'>', ..] | [b'!', b'=', ..] => (2, Tok::NotEqual),
            [b'=', b'=', ..] => (2, Tok::Equal),
            [b'>', b'=', ..] => (2, Tok::GreaterEqual),
            [b'<', ..] => (1, Tok::Less),
            [b'>', ..] => (1, Tok::Greater),
            [b'!', ..] => (1, Tok::Not),
            [b'"', ..] => return self.quoted(from + 1, Tok::String).map(|()| true),
            [b'$', b'"', ..] => return self.quoted(from + 2, Tok::Variable).map(|()| true),
            [b'$', b, ..] if is_other(*b) => {
                let len = 1 + run(&rest[1..], is_other);
                self.value.clear();
                self.value.extend_from_slice(&rest[1..len]);
                (len, Tok::Variable)
            }
            [b, ..] if name == 0 && *b != b'\\' => (1, Tok::Char(*b)),
            _ => return self.name(),
        };
        self.at += len;
        self.shown = (from, self.at);
        self.tok = tok;
        Ok(true)
    }

    /// Passes over a comment, which is not in another.
    fn comment(&mut self) -> Result<()> {
        let inside = &self.text[self.at + 2..];
        match inside.windows(2).position(|w| w == b"*/") {
            Some(n) => {
                self.at += n + 4;
                Ok(())
            }
            None => {
                let end = self.text.len();
                self.fail(end, end, "unexpected end of comment")
            }
        }
    }

    fn quoted(&mut self, from: usize, tok: Tok) -> Result<()> {
        self.at = from;
        self.value.clear();
        loop {
            let rest = &self.text[self.at..];
            let plain = run(rest, |b| b != b'"' && b != b'\\');
            self.value.extend_from_slice(&rest[..plain]);
            self.at += plain;
            match rest.get(plain) {
                Some(b'"') => {
                    self.shown = (self.at, self.at + 1);
                    self.at += 1;
                    self.tok = tok;
                    return Ok(());
                }
                Some(_) => self.escape()?,
                None => return self.fail(self.at, self.at, "unterminated quoted string"),
            }
        }
    }

    /// A name without quotes, which may have escapes; `false` before a
    /// comment, where Postgres forgets it.
    fn name(&mut self) -> Result<bool> {
        self.value.clear();
        loop {
            let rest = &self.text[self.at..];
            let plain = run(rest, is_other);
            self.value.extend_from_slice(&rest[..plain]);
            self.at += plain;
            match &rest[plain..] {
                [b'\\', ..] => self.escape()?,
                [b'/', b'*', ..] => return Ok(false),
                rest => {
                    // What it shows is what ended the name: blanks, or nothing.
                    let blanks = run(rest, is_blank);
                    self.shown = (self.at, self.at + blanks);
                    self.at += blanks;
                    self.tok = keyword(&self.value).map_or(Tok::Name, Tok::Word);
                    return Ok(true);
                }
            }
        }
    }

    /// What a backslash and the characters behind it stand for.
    fn escape(&mut self) -> Result<()> {
        let (from, rest) = (self.at, &self.text[self.at..]);
        let plain = match rest.get(1) {
            Some(b'u') => return self.unicode(),
            Some(b'x') => {
                let hex = run(&rest[2..], |b| b.is_ascii_hexdigit()).min(2);
                self.at += 2 + hex;
                if hex < 2 {
                    return self.fail(from, self.at, "invalid hexadecimal character sequence");
                }
                return self.push(hex_value(&rest[2..4]));
            }
            Some(b'b') => 8,
            Some(b'f') => 12,
            Some(b'n') => b'\n',
            Some(b'r') => b'\r',
            Some(b't') => b'\t',
            Some(b'v') => 11,
            None | Some(b'\n') => {
                return self.fail(from, from + 1, "unexpected end after backslash");
            }
            Some(b) => *b,
        };
        self.value.push(plain);
        self.at += 2;
        Ok(())
    }

    /// `\u0041` or `\u{41}`, and all that follow it: two may be one
    /// character.
    fn unicode(&mut self) -> Result<()> {
        let from = self.at;
        let mut codes = Vec::new();
        while let Some(rest) = self.text[self.at..].strip_prefix(b"\\u") {
            let braced = rest.first() == Some(&b'{');
            let (open, most) = if braced { (1, 6) } else { (0, 4) };
            let hex = run(&rest[open..], |b| b.is_ascii_hexdigit()).min(most);
            let whole = match braced {
                true => hex > 0 && rest.get(1 + hex) == Some(&b'}'),
                false => hex == 4,
            };
            self.at += 2 + open + hex;
            if !whole {
                return self.fail(from, self.at, "invalid Unicode escape sequence");
            }
            self.at += open;
            codes.push(hex_value(&rest[open..open + hex]));
        }
        let mut high = None;
        for code in codes {
            match (code, high) {
                (0xD800..0xDC00, None) => high = Some(code),
                (0xD800..0xDC00, Some(_)) => {
                    let detail = "Unicode high surrogate must not follow a high surrogate.";
                    return Err(invalid(SqlState::InvalidTextRepresentation, detail));
                }
                (0xDC00..0xE000, Some(first)) => {
                    high = None;
                    self.push(0x10000 + ((first & 0x3FF) << 10) + (code & 0x3FF))?;
                }
                (0xDC00..0xE000, None) | (_, Some(_)) => return Err(no_low()),
                (_, None) => self.push(code)?,
            }
        }
        match high {
            Some(_) => Err(no_low()),
            None => Ok(()),
        }
    }

    /// `addUnicodeChar`.
    fn push(&mut self, code: u32) -> Result<()> {
        if code == 0 {
            let message = "unsupported Unicode escape sequence";
            let e = ExecError::new(SqlState::UntranslatableCharacter, message);
            return Err(e.with_detail("\\u0000 cannot be converted to text."));
        }
        let c = char::from_u32(code)
            .ok_or_else(|| ExecError::new(SqlState::SyntaxError, "invalid Unicode code point"))?;
        self.value
            .extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
        Ok(())
    }
}

fn no_low() -> ExecError {
    let detail = "Unicode low surrogate must follow a high surrogate.";
    invalid(SqlState::InvalidTextRepresentation, detail)
}

/// The value of at most eight hexadecimal digits.
fn hex_value(digits: &[u8]) -> u32 {
    let digit = |b: &u8| char::from(*b).to_digit(16).unwrap_or(0);
    digits.iter().fold(0, |v, b| v << 4 | digit(b))
}
