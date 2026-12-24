//! Postgres's default parser: `wparser_def.c`.
//!
//! A text is cut into tokens of 23 kinds, one after another and with nothing left out. The parser goes from character
//! to character through the states of `states`; where a text could go on in two ways it tries the longer one
//! first, and comes back if that comes to nothing.

mod states;
mod table;
#[cfg(test)]
mod tests;

use std::convert::Infallible;

use states::{BINGO, CLEAR, CLRALL, ITEMS, Item, MERGE, POP, PUSH, RERUN, Special, State, Test};

/// The kinds of token, numbered as Postgres does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Kind {
    /// Word, all ASCII.
    AsciiWord = 1,
    /// Word, all letters.
    Word,
    /// Word, letters and digits.
    NumWord,
    /// Email address.
    Email,
    /// URL.
    Url,
    /// Host.
    Host,
    /// Scientific notation.
    Scientific,
    /// Version number.
    Version,
    /// Hyphenated word part, letters and digits.
    NumPart,
    /// Hyphenated word part, all letters.
    Part,
    /// Hyphenated word part, all ASCII.
    AsciiPart,
    /// Space symbols.
    Blank,
    /// XML tag.
    Tag,
    /// Protocol head.
    Protocol,
    /// Hyphenated word, letters and digits.
    NumHyphened,
    /// Hyphenated word, all ASCII.
    AsciiHyphened,
    /// Hyphenated word, all letters.
    Hyphened,
    /// URL path.
    UrlPath,
    /// File or path name.
    File,
    /// Decimal notation.
    Decimal,
    /// Signed integer.
    Signed,
    /// Unsigned integer.
    Unsigned,
    /// XML entity.
    Entity,
}

/// A kind, the name that `ts_token_type` gives it, and what it says of it.
#[rustfmt::skip]
const KINDS: [(Kind, &str, &str); 23] = [
    (Kind::AsciiWord, "asciiword", "Word, all ASCII"),
    (Kind::Word, "word", "Word, all letters"),
    (Kind::NumWord, "numword", "Word, letters and digits"),
    (Kind::Email, "email", "Email address"),
    (Kind::Url, "url", "URL"),
    (Kind::Host, "host", "Host"),
    (Kind::Scientific, "sfloat", "Scientific notation"),
    (Kind::Version, "version", "Version number"),
    (Kind::NumPart, "hword_numpart", "Hyphenated word part, letters and digits"),
    (Kind::Part, "hword_part", "Hyphenated word part, all letters"),
    (Kind::AsciiPart, "hword_asciipart", "Hyphenated word part, all ASCII"),
    (Kind::Blank, "blank", "Space symbols"),
    (Kind::Tag, "tag", "XML tag"),
    (Kind::Protocol, "protocol", "Protocol head"),
    (Kind::NumHyphened, "numhword", "Hyphenated word, letters and digits"),
    (Kind::AsciiHyphened, "asciihword", "Hyphenated word, all ASCII"),
    (Kind::Hyphened, "hword", "Hyphenated word, all letters"),
    (Kind::UrlPath, "url_path", "URL path"),
    (Kind::File, "file", "File or path name"),
    (Kind::Decimal, "float", "Decimal notation"),
    (Kind::Signed, "int", "Signed integer"),
    (Kind::Unsigned, "uint", "Unsigned integer"),
    (Kind::Entity, "entity", "XML entity"),
];

impl Kind {
    /// All of them, by number.
    pub fn all() -> impl Iterator<Item = Kind> {
        KINDS.iter().map(|k| k.0)
    }

    /// As in `ts_token_type`.
    pub fn alias(self) -> &'static str {
        KINDS[self as usize - 1].1
    }

    /// As in `ts_token_type`.
    pub fn description(self) -> &'static str {
        KINDS[self as usize - 1].2
    }
}

/// A piece of a text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Token<'a> {
    /// What it is.
    pub kind: Kind,
    /// As it stands there.
    pub text: &'a str,
}

/// An address whose host is followed by an address, and so on, is looked into so deep.
const DEEPEST: usize = 200;

/// Where the parser is, or was when it tried something.
#[derive(Clone, Copy, Debug)]
struct Place {
    at: usize,
    /// The bytes of the token until here.
    len: usize,
    state: State,
    /// The item of this state to go on with.
    from: u8,
}

const START: Place = Place {
    at: 0,
    len: 0,
    state: State::Base,
    from: 0,
};

/// Whom a call asks whether it may go on, whose memory or time grows with what
/// it is given. A single token can need both in proportion to its text, or more,
/// and a short query can make much of a long vector.
pub trait Watch {
    /// Why it may not.
    type Stop;

    /// Asked before the call holds so many bytes more than it ever has. It does
    /// not say when it gives them back; at its end it has, but for what a
    /// [`Room`] or a builder keeps. A few thousand are not asked for.
    fn hold(&mut self, bytes: usize) -> Result<(), Self::Stop>;

    /// Asked about once in a millisecond, or more often, but for sorting what
    /// is held: some milliseconds for each MB.
    fn go_on(&mut self) -> Result<(), Self::Stop>;
}

impl<W: Watch> Watch for &mut W {
    type Stop = W::Stop;

    fn hold(&mut self, bytes: usize) -> Result<(), W::Stop> {
        (**self).hold(bytes)
    }

    fn go_on(&mut self) -> Result<(), W::Stop> {
        (**self).go_on()
    }
}

/// Lets a parser take what it needs.
#[derive(Clone, Copy, Debug)]
pub struct Unwatched;

impl Watch for Unwatched {
    type Stop = Infallible;

    fn hold(&mut self, _: usize) -> Result<(), Infallible> {
        Ok(())
    }

    fn go_on(&mut self) -> Result<(), Infallible> {
        Ok(())
    }
}

/// The bytes that a parser takes, and a [`Room`] keeps, without asking.
pub const FREE: usize = MANY * size_of::<Place>();
const MANY: usize = 256;

/// How often a parser asks whether to go on.
pub const TURNS: u32 = 1 << 16;

/// The tokens of a text. Its text ends where a character does.
#[derive(Debug)]
pub struct Parser<'a, W = Unwatched> {
    text: &'a str,
    now: Place,
    /// Where it goes back to if what it tries fails.
    tried: Vec<Place>,
    /// Those before are of the token that this one is looked for in.
    base: usize,
    ignore: bool,
    want_host: bool,
    deep: usize,
    /// The turns until it asks.
    turns: u32,
    watch: W,
}

impl<'a> Parser<'a> {
    /// At the begin of `text`.
    pub fn new(text: &'a str) -> Self {
        Self::with(text, Room::default(), Unwatched)
    }
}

impl<'a, W: Watch> Parser<'a, W> {
    /// One that needs no memory of its own.
    pub fn with(text: &'a str, room: Room, watch: W) -> Self {
        let mut tried = room.0;
        tried.clear();
        Parser {
            text,
            now: START,
            tried,
            base: 0,
            ignore: false,
            want_host: false,
            deep: 0,
            turns: TURNS,
            watch,
        }
    }

    /// What the next one may use, taken once this one has done its work.
    /// What it had to ask for is given back.
    pub fn take_room(&mut self) -> Room {
        let mut tried = std::mem::take(&mut self.tried);
        if tried.capacity() > MANY {
            tried = Vec::new();
        }
        Room(tried)
    }

    /// Takes the token of a kind that begins here, looked for from `state`.
    fn takes(&mut self, state: State, kind: Kind) -> Result<bool, W::Stop> {
        if self.deep >= DEEPEST {
            return Ok(false);
        }
        let (now, base, ignore, want_host) = (self.now, self.base, self.ignore, self.want_host);
        self.base = self.tried.len();
        let begin = Place {
            len: 0,
            state: State::Base,
            from: 0,
            ..now
        };
        self.want_host = kind == Kind::Host;
        if !self.want_host {
            self.push(begin)?;
        }
        (self.now.len, self.now.state) = (0, state);
        self.ignore = false;
        self.deep += 1;
        let taken = self
            .token()?
            .filter(|t| t.kind == kind)
            .map_or(0, |t| t.text.len());
        self.tried.truncate(self.base);
        self.deep -= 1;
        (self.base, self.ignore, self.want_host) = (base, ignore, want_host);
        self.now = Place {
            at: now.at + taken,
            len: now.len + taken,
            ..now
        };
        Ok(taken > 0)
    }

    pub(crate) fn watch(&mut self) -> &mut W {
        &mut self.watch
    }

    fn push(&mut self, place: Place) -> Result<(), W::Stop> {
        let (len, capacity) = (self.tried.len(), self.tried.capacity());
        if len == capacity {
            let more = (2 * capacity).max(16);
            if more > MANY {
                // Those there are move, so for a moment both are held, and
                // before both the last and the ones before it were.
                let known = if capacity > MANY { capacity / 2 } else { 0 };
                self.watch.hold((more - known) * size_of::<Place>())?;
            }
            self.tried.reserve_exact(more - len);
        }
        self.tried.push(place);
        Ok(())
    }

    /// The last place, unless it is not this token's.
    fn back(&mut self) -> Option<Place> {
        if self.tried.len() > self.base {
            self.tried.pop()
        } else {
            None
        }
    }

    /// The first item from the nth that counts for a character.
    fn item(&mut self, mut n: usize, b: Option<u8>) -> Result<usize, W::Stop> {
        let items = ITEMS[self.now.state as usize];
        loop {
            let test = items[n].test;
            let holds = match table::holds(test, b, self.ignore) {
                Some(holds) => holds,
                None => match test {
                    Test::Host => self.takes(State::Base, Kind::Host)?,
                    Test::UrlPath => self.takes(State::URLPathFirst, Kind::UrlPath)?,
                    _ => std::mem::take(&mut self.want_host),
                },
            };
            if holds {
                return Ok(n);
            }
            n += 1;
        }
    }

    fn special(&mut self, what: Special, begin: usize) {
        match what {
            Special::None => {}
            Special::Tags => {
                let tag = &self.text.as_bytes()[begin..begin + self.now.len];
                if tag.eq_ignore_ascii_case(b"<script") || tag.eq_ignore_ascii_case(b"<style") {
                    self.ignore = true;
                } else if tag.eq_ignore_ascii_case(b"</script")
                    || tag.eq_ignore_ascii_case(b"</style")
                {
                    self.ignore = false;
                }
            }
            Special::Url => {
                self.want_host = true;
                self.now.at -= self.now.len;
            }
            Special::Hyphen => self.now.at -= self.now.len,
            Special::Version => {
                self.now.at -= self.now.len;
                self.now.len = 0;
            }
        }
    }

    /// The next token.
    fn token(&mut self) -> Result<Option<Token<'a>>, W::Stop> {
        if self.now.at >= self.text.len() {
            return Ok(None);
        }
        let begin = self.now.at;
        self.now.from = 0;
        loop {
            self.turns -= 1;
            if self.turns == 0 {
                self.turns = TURNS;
                self.watch.go_on()?;
            }
            let b = self.text.as_bytes().get(self.now.at).copied();
            // How long the character is, before an item takes more than it.
            let step = b.map_or(0, char_len);
            let n = if self.now.from == 0 {
                let go = table::go(self.ignore, self.now.state, b);
                if go.item == table::PLAIN {
                    self.now.state = go.then;
                    self.now.at += step;
                    self.now.len += step;
                    continue;
                }
                self.item(usize::from(go.item), b)?
            } else {
                self.item(usize::from(self.now.from), b)?
            };
            let item: Item = ITEMS[self.now.state as usize][n];
            self.special(item.special, begin);
            let len = self.now.len;
            if item.does & BINGO != 0 {
                self.now.len = 0;
            }
            if item.does & POP != 0 {
                // Each state that goes back was come to by a `PUSH`.
                let Some(before) = self.back() else {
                    return Ok(None);
                };
                self.now = before;
            } else if item.does & PUSH != 0 {
                self.push(Place {
                    from: n as u8 + 1,
                    ..self.now
                })?;
            } else if item.does & CLEAR != 0 {
                self.back();
            } else if item.does & CLRALL != 0 {
                self.tried.truncate(self.base);
            } else if item.does & MERGE != 0 {
                // The character after is not asked what comes before the `PUSH`, as in Postgres.
                let Some(before) = self.back() else {
                    return Ok(None);
                };
                (self.now.state, self.now.from) = (before.state, before.from);
            }
            if item.does & (POP | MERGE) == 0 {
                self.now.from = 0;
            }
            if item.then != State::Same {
                self.now.state = item.then;
            }
            if let Some(kind) = item.kind {
                let text = &self.text[begin..begin + len];
                return Ok(Some(Token { kind, text }));
            }
            if item.does & RERUN == 0 && self.now.at >= self.text.len() {
                return Ok(None);
            }
            if item.does & (RERUN | POP) == 0 {
                self.now.at += step;
                self.now.len += step;
            }
        }
    }
}

/// How long the character is that begins with this byte.
fn char_len(b: u8) -> usize {
    match b {
        0..0x80 => 1,
        0x80..0xe0 => 2,
        0xe0..0xf0 => 3,
        _ => 4,
    }
}

/// Memory for a [`Parser`], used again for the next text.
#[derive(Debug, Default)]
pub struct Room(Vec<Place>);

impl<'a, W: Watch> Iterator for Parser<'a, W> {
    type Item = Result<Token<'a>, W::Stop>;

    /// After a stop there is no other token.
    fn next(&mut self) -> Option<Self::Item> {
        let token = self.token();
        if token.is_err() {
            self.now.at = self.text.len();
        }
        token.transpose()
    }
}
