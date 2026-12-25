//! Dictionaries, which make a word a lexeme or drop it, and configurations,
//! which choose the dictionary for each kind of token.

use crate::parser::{self, Kind, Parser, Token, Watch};
use crate::stem::Language;
use std::sync::LazyLock;

/// The longest word a stemmer is given, in bytes.
const LONGEST: usize = 1000;

/// A dictionary Postgres comes with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Dictionary {
    /// `simple`: the word in lower case.
    Simple,
    /// `<language>_stem`: the word's stem, unless the language's list of stop
    /// words has it.
    Stem(Language),
}

impl Dictionary {
    /// The lexeme of a word, written into `room`; `None` for a stop word.
    pub fn lexeme<'a>(self, word: &'a str, room: &'a mut Vec<u8>) -> Option<&'a str> {
        if word.is_empty() {
            return None;
        }
        lower(word, room);
        if let Self::Stem(language) = self
            && word.len() <= LONGEST
        {
            if is_stop(language, room) {
                return None;
            }
            language.stem(room);
            if room.is_empty() {
                lower(word, room);
            }
        }
        // A stemmer replaces whole characters, so this does not fail.
        Some(str::from_utf8(room).unwrap_or(word))
    }
}

/// The word with its ASCII letters in lower case, which is what the `C`
/// collation makes of it.
fn lower(word: &str, room: &mut Vec<u8>) {
    room.clear();
    room.extend_from_slice(word.as_bytes());
    room.make_ascii_lowercase();
}

/// Postgres's lists.
static STOPS: LazyLock<[Stops; Language::ALL.len()]> =
    LazyLock::new(|| Language::ALL.map(|language| Stops::new(list(language))));

fn is_stop(language: Language, word: &[u8]) -> bool {
    STOPS[language as usize].has(word)
}

/// A set of words, each at the first free place from where its hash says.
struct Stops {
    /// At most a quarter is taken; an empty word is a free place.
    places: Vec<&'static [u8]>,
}

impl Stops {
    fn new(list: &'static str) -> Self {
        let words = list.split_ascii_whitespace();
        let size = (4 * words.clone().count()).next_power_of_two();
        let mut stops = Self {
            places: vec![b""; size],
        };
        for word in words.map(str::as_bytes) {
            let at = stops.find(word);
            stops.places[at] = word;
        }
        stops
    }

    fn has(&self, word: &[u8]) -> bool {
        !self.places[self.find(word)].is_empty()
    }

    /// Where a word is, or would be.
    fn find(&self, word: &[u8]) -> usize {
        let mask = self.places.len() - 1;
        let mut at = hash(word) & mask;
        while !self.places[at].is_empty() && self.places[at] != word {
            at = (at + 1) & mask;
        }
        at
    }
}

/// Of the length and the last eight bytes.
fn hash(word: &[u8]) -> usize {
    let tail = word.last_chunk().map_or_else(
        || word.iter().fold(0, |h, b| h << 8 | u64::from(*b)),
        |tail| u64::from_be_bytes(*tail),
    );
    let mixed = (tail ^ word.len() as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    (mixed >> 48) as usize
}

fn list(language: Language) -> &'static str {
    match language {
        Language::Danish => include_str!("stop/danish.stop"),
        Language::Dutch => include_str!("stop/dutch.stop"),
        Language::English => include_str!("stop/english.stop"),
        Language::Finnish => include_str!("stop/finnish.stop"),
        Language::French => include_str!("stop/french.stop"),
        Language::German => include_str!("stop/german.stop"),
        Language::Hungarian => include_str!("stop/hungarian.stop"),
        Language::Italian => include_str!("stop/italian.stop"),
        Language::Nepali => include_str!("stop/nepali.stop"),
        Language::Norwegian => include_str!("stop/norwegian.stop"),
        Language::Portuguese => include_str!("stop/portuguese.stop"),
        Language::Russian => include_str!("stop/russian.stop"),
        Language::Spanish => include_str!("stop/spanish.stop"),
        Language::Swedish => include_str!("stop/swedish.stop"),
        Language::Turkish => include_str!("stop/turkish.stop"),
        _ => "",
    }
}

/// A text search configuration Postgres comes with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Configuration {
    /// `simple`.
    Simple,
    /// The configuration of a language, under its name.
    Of(Language),
}

impl Configuration {
    /// Every configuration.
    pub fn all() -> impl Iterator<Item = Self> {
        std::iter::once(Self::Simple).chain(Language::ALL.map(Self::Of))
    }

    /// The name, as Postgres writes it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Simple => "simple",
            Self::Of(language) => language.name(),
        }
    }

    /// The configuration of this name.
    pub fn named(name: &str) -> Option<Self> {
        Self::all().find(|c| c.name() == name)
    }

    /// The dictionary for tokens of a kind; `None` if they are not indexed.
    pub fn dictionary(self, kind: Kind) -> Option<Dictionary> {
        let ascii = match kind {
            Kind::Tag | Kind::Protocol | Kind::Entity | Kind::Blank => return None,
            Kind::AsciiWord | Kind::AsciiHyphened | Kind::AsciiPart => true,
            Kind::Word | Kind::Hyphened | Kind::Part => false,
            _ => return Some(Dictionary::Simple),
        };
        Some(match self {
            Self::Simple => Dictionary::Simple,
            // These two write words of ASCII letters in English too.
            Self::Of(Language::Hindi | Language::Russian) if ascii => {
                Dictionary::Stem(Language::English)
            }
            Self::Of(language) => Dictionary::Stem(language),
        })
    }

    /// Reads a text. A `room` that is used again saves allocations.
    pub fn read<'a, 'r, W: Watch>(
        self,
        text: &'a str,
        room: &'r mut Room,
        watch: W,
    ) -> Reader<'a, 'r, W> {
        let parser = Parser::with(text, std::mem::take(&mut room.parser), watch);
        Reader {
            configuration: self,
            parser,
            room,
        }
    }
}

/// The tokens of a text that have a dictionary, and what that makes of them.
///
/// Postgres's parser takes time in the square of the length for some texts,
/// and so does this one, and memory in proportion to it for some: `W` is asked
/// for both, within a token too.
#[derive(Debug)]
pub struct Reader<'a, 'r, W: Watch> {
    configuration: Configuration,
    parser: Parser<'a, W>,
    room: &'r mut Room,
}

impl<'a, W: Watch> Reader<'a, '_, W> {
    pub(crate) fn watch(&mut self) -> &mut W {
        self.parser.watch()
    }

    /// The next one.
    pub fn read(&mut self) -> Result<Option<(Token<'a>, Read<'_>)>, W::Stop> {
        loop {
            let Some(token) = self.parser.next().transpose()? else {
                return Ok(None);
            };
            if token.text.len() > MAX_LEXEME {
                return Ok(Some((token, Read::TooLong)));
            }
            if let Some(dictionary) = self.configuration.dictionary(token.kind) {
                return Ok(Some((token, self.reads(dictionary, token))));
            }
        }
    }

    /// What became of the next token, beside the watch.
    pub(crate) fn next_with(&mut self) -> Result<(&mut W, Option<Read<'_>>), W::Stop> {
        let read = loop {
            let Some(token) = self.parser.next().transpose()? else {
                break None;
            };
            if token.text.len() > MAX_LEXEME {
                break Some(Read::TooLong);
            }
            if let Some(dictionary) = self.configuration.dictionary(token.kind) {
                let lexeme = dictionary.lexeme(token.text, &mut self.room.word);
                break Some(lexeme.map_or(Read::Stop, Read::Lexeme));
            }
        };
        Ok((self.parser.watch(), read))
    }

    /// The next token, and what becomes of it if it has a dictionary.
    pub(crate) fn any(&mut self) -> Result<Option<(Token<'a>, Option<Read<'_>>)>, W::Stop> {
        let Some(token) = self.parser.next().transpose()? else {
            return Ok(None);
        };
        Ok(Some((token, self.look(token))))
    }

    #[inline]
    fn look<'s>(&'s mut self, token: Token<'s>) -> Option<Read<'s>> {
        if token.text.len() > MAX_LEXEME {
            return Some(Read::TooLong);
        }
        let dictionary = self.configuration.dictionary(token.kind)?;
        Some(self.reads(dictionary, token))
    }

    #[inline]
    fn reads<'s>(&'s mut self, dictionary: Dictionary, token: Token<'s>) -> Read<'s> {
        let lexeme = dictionary.lexeme(token.text, &mut self.room.word);
        lexeme.map_or(Read::Stop, Read::Lexeme)
    }
}

impl<W: Watch> Drop for Reader<'_, '_, W> {
    fn drop(&mut self) {
        self.room.parser = self.parser.take_room();
    }
}

/// Memory for [`Configuration::read`].
#[derive(Debug, Default)]
pub struct Room {
    word: Vec<u8>,
    parser: parser::Room,
}

/// What became of a token. A lexeme and a stop word take a position each, a
/// token that is too long takes none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Read<'a> {
    /// It is searched for as this.
    Lexeme(&'a str),
    /// It is too common to be searched for.
    Stop,
    /// It has more than [`MAX_LEXEME`] bytes: Postgres leaves it out with a
    /// notice, whatever its kind.
    TooLong,
}

/// The longest lexeme, in bytes.
pub const MAX_LEXEME: usize = 2047;
