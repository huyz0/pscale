//! Postgres's default parser: `wparser_def.c`.
//!
//! A text is cut into tokens of 23 kinds, one after another and with nothing left out. The parser goes from character
//! to character through the states of [`states`]; where a text could go on in two ways it tries the longer one
//! first, and comes back if that comes to nothing.

mod states;
mod table;
#[cfg(test)]
mod tests;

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
    from: usize,
}

const START: Place = Place {
    at: 0,
    len: 0,
    state: State::Base,
    from: 0,
};

/// The tokens of a text. Its text ends where a character does.
#[derive(Debug)]
pub struct Parser<'a> {
    text: &'a str,
    now: Place,
    /// Where it goes back to if what it tries fails.
    tried: Vec<Place>,
    /// Those before are of the token that this one is looked for in.
    base: usize,
    ignore: bool,
    want_host: bool,
    deep: usize,
}

impl<'a> Parser<'a> {
    /// At the begin of `text`.
    pub fn new(text: &'a str) -> Self {
        Self::with(text, Room::default())
    }

    /// One that needs no memory of its own.
    pub fn with(text: &'a str, room: Room) -> Self {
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
        }
    }

    /// What the next one may use, taken once this one has done its work.
    pub fn take_room(&mut self) -> Room {
        Room(std::mem::take(&mut self.tried))
    }

    /// Takes the token of a kind that begins here, looked for from `state`.
    fn takes(&mut self, state: State, kind: Kind) -> bool {
        if self.deep >= DEEPEST {
            return false;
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
            self.tried.push(begin);
        }
        (self.now.len, self.now.state) = (0, state);
        self.ignore = false;
        self.deep += 1;
        let taken = self
            .token()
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
        taken > 0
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
    fn item(&mut self, mut n: usize, b: Option<u8>) -> usize {
        let items = ITEMS[self.now.state as usize];
        loop {
            let holds = table::holds(items[n].test, b, self.ignore);
            if holds.unwrap_or_else(|| match items[n].test {
                Test::Host => self.takes(State::Base, Kind::Host),
                Test::UrlPath => self.takes(State::URLPathFirst, Kind::UrlPath),
                _ => std::mem::take(&mut self.want_host),
            }) {
                return n;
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
    fn token(&mut self) -> Option<Token<'a>> {
        if self.now.at >= self.text.len() {
            return None;
        }
        let begin = self.now.at;
        self.now.from = 0;
        loop {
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
                self.item(usize::from(go.item), b)
            } else {
                self.item(self.now.from, b)
            };
            let item: Item = ITEMS[self.now.state as usize][n];
            self.special(item.special, begin);
            let len = self.now.len;
            if item.does & BINGO != 0 {
                self.now.len = 0;
            }
            if item.does & POP != 0 {
                // Each state that goes back was come to by a `PUSH`.
                self.now = self.back()?;
            } else if item.does & PUSH != 0 {
                self.tried.push(Place {
                    from: n + 1,
                    ..self.now
                });
            } else if item.does & CLEAR != 0 {
                self.back();
            } else if item.does & CLRALL != 0 {
                self.tried.truncate(self.base);
            } else if item.does & MERGE != 0 {
                // The character after is not asked what comes before the `PUSH`, as in Postgres.
                let before = self.back()?;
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
                return Some(Token { kind, text });
            }
            if item.does & RERUN == 0 && self.now.at >= self.text.len() {
                return None;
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

impl<'a> Iterator for Parser<'a> {
    type Item = Token<'a>;

    fn next(&mut self) -> Option<Token<'a>> {
        self.token()
    }
}
