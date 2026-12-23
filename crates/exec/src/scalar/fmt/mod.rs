//! The templates of `to_char`, `to_date`, `to_timestamp` and `to_number`
//! (Postgres's `formatting.c`), read once into a list of parts.

use std::convert::Infallible;

mod date_in;
mod date_keys;
pub(crate) mod date_make;
pub(crate) mod date_out;
pub(crate) mod date_std;
mod date_text;
mod iso;
pub(crate) mod number;
pub(crate) mod number_in;
mod number_out;
pub(crate) mod shown;

pub(crate) use date_keys::DateTemplate;

/// The case a keyword is written in, which some results follow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Case {
    Upper,
    Title,
    Lower,
}

/// What a template says around a keyword.
#[derive(Clone, Copy, Debug)]
struct Marks {
    /// `FM` before it: no padding.
    fill: bool,
    /// `TM` before it: in the locale's words, which are English.
    locale: bool,
    /// `TH` or `th` after it: an ordinal, in upper case or not.
    ordinal: Option<bool>,
    case: Case,
}

impl Marks {
    fn new() -> Marks {
        Marks {
            fill: false,
            locale: false,
            ordinal: None,
            case: Case::Upper,
        }
    }
}

/// A keyword, as written in upper case, or with one capital alone.
#[derive(Debug)]
struct Keyword<K: 'static> {
    name: &'static str,
    key: K,
}

/// A part of a template.
#[derive(Debug)]
enum Part<K: 'static> {
    Key(&'static Keyword<K>, Marks),
    /// Text for itself.
    Text(char),
    /// Punctuation.
    Separator(char),
    Space(char),
}

impl<K> Part<K> {
    /// The character of a part that is none of the keywords.
    fn text(&self) -> Option<char> {
        match self {
            Part::Key(..) => None,
            Part::Text(c) | Part::Separator(c) | Part::Space(c) => Some(*c),
        }
    }
}

/// `isspace` of C.
fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t'..=b'\r')
}

/// `is_separator_char`: printable ASCII that is no letter and no digit.
fn is_separator(b: u8) -> bool {
    b.is_ascii_punctuation()
}

/// The keyword that `s` starts with: the first of the list, which has a
/// longer one before its beginning.
fn keyword<K>(s: &[u8], keys: &'static [Keyword<K>]) -> Option<(&'static Keyword<K>, Case)> {
    let first = *s.first()?;
    let lower = first.is_ascii_lowercase();
    keys.iter().find_map(|k| {
        let name = k.name.as_bytes();
        let title = name.get(1).is_some_and(u8::is_ascii_lowercase);
        let start = s.get(..name.len())?;
        let same = match lower {
            true => {
                !title
                    && name
                        .iter()
                        .zip(start)
                        .all(|(n, b)| n.to_ascii_lowercase() == *b)
            }
            false => name == start,
        };
        let case = match (lower, title) {
            (true, _) => Case::Lower,
            (_, true) => Case::Title,
            _ => Case::Upper,
        };
        same.then_some((k, case))
    })
}

/// `parse_format`: `text` in parts; `marked` where keywords take `FM`,
/// `TM`, `TH` and `SP` with them. At most a part a byte. What is neither a
/// keyword nor quoted is `other`'s to read, which gives what comes after it
/// too.
fn parse<K, E>(
    text: &str,
    keys: &'static [Keyword<K>],
    marked: bool,
    other: impl Fn(&str) -> Result<(Part<K>, &str), E>,
) -> Result<Vec<Part<K>>, E> {
    let mut parts = Vec::with_capacity(text.len());
    let mut s = text;
    while !s.is_empty() {
        let mut marks = Marks::new();
        if marked {
            if let Some(rest) = s.strip_prefix("FM").or_else(|| s.strip_prefix("fm")) {
                (marks.fill, s) = (true, rest);
            } else if let Some(rest) = s.strip_prefix("TM").or_else(|| s.strip_prefix("tm")) {
                (marks.locale, s) = (true, rest);
            }
        }
        if let Some((k, case)) = keyword(s.as_bytes(), keys) {
            marks.case = case;
            s = &s[k.name.len()..];
            if marked {
                if let Some(rest) = s.strip_prefix("TH") {
                    (marks.ordinal, s) = (Some(true), rest);
                } else if let Some(rest) = s.strip_prefix("th") {
                    (marks.ordinal, s) = (Some(false), rest);
                } else if let Some(rest) = s.strip_prefix("SP") {
                    s = rest;
                }
            }
            parts.push(Part::Key(k, marks));
        } else if let Some(rest) = s.strip_prefix('"') {
            s = quoted(rest, &mut parts);
        } else {
            let part;
            (part, s) = other(s)?;
            parts.push(part);
        }
    }
    Ok(parts)
}

/// The character that `s` starts with, for itself; a separator only where
/// there are `separators`.
fn itself<K>(s: &str, separators: bool) -> Result<(Part<K>, &str), Infallible> {
    // A backslash means itself but before a quote.
    let s = match s.starts_with("\\\"") {
        true => &s[1..],
        false => s,
    };
    let mut chars = s.chars();
    let c = chars.next().unwrap_or_default();
    let part = match u8::try_from(c) {
        Ok(b) if separators && is_separator(b) => Part::Separator(c),
        Ok(b) if is_space(b) => Part::Space(c),
        _ => Part::Text(c),
    };
    Ok((part, chars.as_str()))
}

/// The text up to the next quote, where a backslash quotes a character;
/// what comes after it.
fn quoted<'a, K>(s: &'a str, parts: &mut Vec<Part<K>>) -> &'a str {
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        let c = match c {
            '"' => break,
            '\\' => chars.next().unwrap_or(c),
            _ => c,
        };
        parts.push(Part::Text(c));
    }
    chars.as_str()
}

/// `get_th`: the ending of a number whose last two digits are given.
fn ordinal(tens: u8, ones: u8, upper: bool) -> [u8; 2] {
    let end = match (tens, ones) {
        (b'1', _) => *b"th",
        (_, b'1') => *b"st",
        (_, b'2') => *b"nd",
        (_, b'3') => *b"rd",
        _ => *b"th",
    };
    if upper {
        end.map(|b| b.to_ascii_uppercase())
    } else {
        end
    }
}
