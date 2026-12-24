//! Reads the text form of a vector, and the words in that of a query.

use super::{MAX_BYTES, MAX_PLACES, Place, Weight, Writer, too_long, word_too_long};
use crate::dictionary::MAX_LEXEME;
use crate::qsort::qsort;
use crate::refused::{Refused, SYNTAX, refused};
use std::cmp::Ordering;

/// What is wrong with a text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fault {
    Syntax,
    /// It ends with a backslash.
    Escape,
    /// A place is 0.
    Place,
}

impl Fault {
    /// The error for a text of this type.
    pub fn of(self, kind: &str, text: &str) -> Refused {
        let what = match self {
            Self::Syntax => format!("syntax error in {kind}"),
            Self::Escape => "there is no escaped character".to_owned(),
            Self::Place => format!("wrong position info in {kind}"),
        };
        refused(SYNTAX, format!("{what}: \"{text}\""))
    }
}

/// Cuts a text into words. Nothing it looks for is part of a longer
/// character, so it goes byte by byte.
pub(crate) struct Lexer<'a> {
    pub text: &'a [u8],
    pub at: usize,
    /// Whether an operator of a query ends a word, and a colon too.
    pub query: bool,
    /// Whether this is what a user of a search engine would write: no quotes
    /// and escapes, but a double quote ends a word.
    pub web: bool,
}

#[derive(Clone, Copy)]
enum State {
    /// Before a word.
    Before,
    /// In a word without quotes.
    Word,
    /// In a word with quotes.
    Quoted,
    /// After a quote, which may be the last or the first of two.
    Quote,
    /// After a word.
    After,
    /// Before a place.
    Place,
    /// After a place.
    Placed,
}

/// As `isspace` has it in the `C` locale.
pub(crate) fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t'..=b'\r')
}

/// Whether this may be an operator of a query, or a parenthesis.
pub(crate) fn is_operator(byte: u8) -> bool {
    matches!(byte, b'!' | b'&' | b'|' | b'(' | b')' | b'<')
}

impl Lexer<'_> {
    /// The byte here, 0 at the end: a text has none of these.
    fn here(&self) -> u8 {
        self.text.get(self.at).copied().unwrap_or(0)
    }

    /// Whether the word ends here.
    fn ends(&self, byte: u8) -> bool {
        byte == 0 || is_space(byte) || self.query && is_operator(byte) || self.web && byte == b'"'
    }

    /// Takes a backslash and what follows it.
    fn escaped(&mut self, word: &mut Vec<u8>) -> Result<(), Fault> {
        self.at += 1;
        match self.here() {
            0 => Err(Fault::Escape),
            byte => {
                word.push(byte);
                Ok(())
            }
        }
    }

    /// Appends the next word to `word` and its places to `places`; `false` at
    /// the end.
    pub fn next(&mut self, word: &mut Vec<u8>, places: &mut Vec<Place>) -> Result<bool, Fault> {
        let start = word.len();
        let mut state = State::Before;
        loop {
            let byte = self.here();
            match state {
                State::Before => match byte {
                    0 => return Ok(false),
                    b'\'' if !self.web => state = State::Quoted,
                    b'\\' if !self.web => {
                        self.escaped(word)?;
                        state = State::Word;
                    }
                    _ if is_space(byte) => {}
                    _ if self.ends(byte) => return Err(Fault::Syntax),
                    _ => {
                        word.push(byte);
                        state = State::Word;
                    }
                },
                State::Word => match byte {
                    b'\\' if !self.web => self.escaped(word)?,
                    _ if self.ends(byte) => return Ok(true),
                    b':' if self.query => return Ok(true),
                    b':' => state = State::Place,
                    _ => word.push(byte),
                },
                State::Quoted => match byte {
                    0 => return Err(Fault::Syntax),
                    b'\'' => state = State::Quote,
                    b'\\' => self.escaped(word)?,
                    _ => word.push(byte),
                },
                State::Quote => {
                    if byte == b'\'' {
                        word.push(byte);
                        state = State::Quoted;
                    } else if word.len() == start {
                        return Err(Fault::Syntax);
                    } else if self.query {
                        return Ok(true);
                    } else {
                        state = State::After;
                        continue;
                    }
                }
                State::After => {
                    if byte != b':' {
                        return Ok(true);
                    }
                    state = State::Place;
                }
                State::Place => {
                    if !byte.is_ascii_digit() {
                        return Err(Fault::Syntax);
                    }
                    places.push(self.place()?);
                    state = State::Placed;
                }
                State::Placed => match byte {
                    0 => return Ok(true),
                    b',' => state = State::Place,
                    b'0'..=b'9' => {}
                    b'*' => weigh(places, Weight::A)?,
                    b'a'..=b'd' | b'A'..=b'D' => {
                        weigh(places, Weight::named(byte).unwrap_or(Weight::D))?;
                    }
                    _ if is_space(byte) => return Ok(true),
                    _ => return Err(Fault::Syntax),
                },
            }
            self.at += 1;
        }
    }

    /// The place here, as `atoi` reads it into 32 bits.
    fn place(&self) -> Result<Place, Fault> {
        let digits = self.text[self.at..]
            .iter()
            .take_while(|byte| byte.is_ascii_digit());
        let number = digits.fold(0i64, |n, digit| {
            n.saturating_mul(10).saturating_add(i64::from(digit - b'0'))
        }) as i32;
        // One below 0 keeps its lower bits, one above the last is the last.
        let at = number.min(i32::from(super::LAST_PLACE)) as u32 & u32::from(super::LAST_PLACE);
        match at {
            0 => Err(Fault::Place),
            at => Ok(Place::new(at)),
        }
    }
}

/// Gives the last place a weight, unless it has one.
fn weigh(places: &mut [Place], weight: Weight) -> Result<(), Fault> {
    match places.last_mut() {
        Some(place) if place.weight() == Weight::D => {
            *place = place.weighing(weight);
            Ok(())
        }
        _ => Err(Fault::Syntax),
    }
}

struct Word {
    at: usize,
    len: usize,
    /// Its places among all.
    places: std::ops::Range<usize>,
}

/// Reads a vector's text form, and appends the value to `out`.
pub fn read(text: &str, out: &mut Vec<u8>) -> Result<(), Refused> {
    let mut lexer = Lexer {
        text: text.as_bytes(),
        at: 0,
        query: false,
        web: false,
    };
    let (mut data, mut places, mut words) = (Vec::with_capacity(text.len()), vec![], vec![]);
    loop {
        let (at, first) = (data.len(), places.len());
        let found = lexer
            .next(&mut data, &mut places)
            .map_err(|fault| fault.of("tsvector", text))?;
        if !found {
            break;
        }
        let len = data.len() - at;
        if len > MAX_LEXEME {
            return Err(word_too_long(len));
        }
        if at > MAX_BYTES {
            return Err(too_long(at));
        }
        words.push(Word {
            at,
            len,
            places: first..places.len(),
        });
    }
    let lexeme = |word: &Word| &data[word.at..word.at + word.len];
    qsort(&mut words, &|a, b| lexeme(a).cmp(lexeme(b)));
    let mut writer = Writer::new(out, words.len(), data.len() + 4 * places.len());
    let mut merged = vec![];
    for same in words.chunk_by(|a, b| lexeme(a).cmp(lexeme(b)) == Ordering::Equal) {
        merged.clear();
        for word in same {
            merged.extend_from_slice(&places[word.places.clone()]);
        }
        unique(&mut merged);
        writer.push(lexeme(&same[0]), merged.iter().copied());
    }
    writer.finish()
}

/// Puts places in order, each once with the greatest weight it has. What
/// comes after the last place there is, or after the 256th, is dropped.
fn unique(places: &mut Vec<Place>) {
    qsort(places, &|a, b| a.at().cmp(&b.at()));
    let mut kept = 0;
    for n in 1..places.len() {
        let place = places[n];
        if place.at() == places[kept].at() {
            places[kept] = place.weighing(place.weight().max(places[kept].weight()));
        } else {
            kept += 1;
            places[kept] = place;
            if kept == MAX_PLACES - 1 || place.at() == super::LAST_PLACE {
                break;
            }
        }
    }
    places.truncate(kept + 1);
}
