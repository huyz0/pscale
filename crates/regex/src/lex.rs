//! The tokens of a pattern: a port of Postgres's `regc_lex.c`.

mod escape;

use crate::chars::Named;
use crate::{Error, Flags};

/// A token.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Token {
    /// Before the first one.
    Start,
    /// The end of the pattern.
    End,
    /// An ordinary character.
    Plain(u32),
    /// A digit of a bound.
    Digit(u32),
    Comma,
    /// `\1`.
    Backref(u32),
    /// `[.`
    Element,
    /// `[=`
    Equivalents,
    /// `[:`
    Class,
    /// The end of one of these three.
    EndName,
    /// `\d`, `\s` or `\w`.
    In(Named),
    /// `\D`, `\S` or `\W`.
    NotIn(Named),
    /// `-` that may make a range.
    Range,
    /// `(?=` and its kin.
    Look {
        ahead: bool,
        positive: bool,
    },
    /// `\A`
    TextStart,
    /// `\Z`
    TextEnd,
    /// `^`
    LineStart,
    /// `$`
    LineEnd,
    /// `\m`
    WordStart,
    /// `\M`
    WordEnd,
    /// `\y`
    WordEdge,
    /// `\Y`
    NotWordEdge,
    Any,
    Or,
    /// `*`, `+` or `?`: the fewest and the most, and whether many are
    /// preferred.
    Repeat {
        min: u16,
        max: Option<u16>,
        greedy: bool,
    },
    /// `{`
    Bound,
    /// `}`
    EndBound {
        greedy: bool,
    },
    /// `(`
    Open {
        capture: bool,
    },
    /// `)`
    Close,
    /// `[`
    Bracket {
        negated: bool,
    },
    /// `]`
    EndBracket,
}

/// What the next token is part of.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Within {
    /// An extended or advanced expression.
    Extended,
    Basic,
    /// A literal string.
    Quoted,
    ExtendedBound,
    BasicBound,
    Brackets,
    /// `[.`, `[=` or `[:`, which the character ends.
    Name(char),
}

pub(crate) struct Lexer<'a> {
    pattern: &'a [u32],
    pub(crate) at: usize,
    pub(crate) flags: Flags,
    within: Within,
    last: Token,
    pub(crate) next: Token,
    /// How many groups were opened, for what `\12` means.
    pub(crate) groups: usize,
}

type Lexed<T> = std::result::Result<T, Error>;

impl<'a> Lexer<'a> {
    /// At the first token, past what `***` and `(?` say of the whole.
    pub(crate) fn new(pattern: &'a [u32], flags: Flags) -> Lexed<Lexer<'a>> {
        let mut l = Lexer {
            pattern,
            at: 0,
            flags,
            within: Within::Quoted,
            last: Token::Start,
            next: Token::Start,
            groups: 0,
        };
        l.prefixes()?;
        l.within = if l.flags.has(Flags::QUOTE) {
            Within::Quoted
        } else {
            l.whole()
        };
        l.advance()?;
        Ok(l)
    }

    /// What is outside brackets and bounds.
    fn whole(&self) -> Within {
        if self.flags.has(Flags::EXTENDED) {
            Within::Extended
        } else {
            Within::Basic
        }
    }

    fn peek(&self, ahead: usize) -> Option<char> {
        let c = self.pattern.get(self.at + ahead)?;
        char::from_u32(*c)
    }

    fn follows(&self, s: &str) -> bool {
        s.chars().enumerate().all(|(i, c)| self.peek(i) == Some(c))
    }

    /// Steps over `s` if it is next.
    fn eat(&mut self, s: &str) -> bool {
        let found = self.follows(s);
        if found {
            self.at += s.len();
        }
        found
    }

    fn ended(&self) -> bool {
        self.at == self.pattern.len()
    }

    fn take(&mut self) -> Option<u32> {
        let c = self.pattern.get(self.at)?;
        self.at += 1;
        Some(*c)
    }

    fn prefixes(&mut self) -> Lexed<()> {
        if self.flags.has(Flags::QUOTE) {
            return Ok(());
        }
        if self.follows("***") && self.peek(3).is_some() {
            match self.peek(3) {
                Some('?') => return Err(Error::Pattern),
                Some('=') => {
                    self.flags.set(Flags::QUOTE);
                    let not = Flags::ADVANCED | Flags::EXPANDED | Flags::NEWLINE;
                    self.flags.clear(not);
                    self.at += 4;
                    return Ok(());
                }
                Some(':') => {
                    self.flags.set(Flags::ADVANCED);
                    self.at += 4;
                }
                _ => return Err(Error::Repeat),
            }
        }
        if !self.flags.has(Flags::ADVANCED) {
            return Ok(());
        }
        let letter = |c: Option<char>| c.filter(char::is_ascii_alphabetic);
        if !self.follows("(?") || letter(self.peek(2)).is_none() {
            return Ok(());
        }
        self.at += 2;
        while let Some(c) = letter(self.peek(0)) {
            self.at += 1;
            let f = &mut self.flags;
            match c {
                'b' => f.clear(Flags::ADVANCED | Flags::QUOTE),
                'c' => f.clear(Flags::ICASE),
                'e' => {
                    f.set(Flags::EXTENDED);
                    f.clear(Flags::ADVF | Flags::QUOTE);
                }
                'i' => f.set(Flags::ICASE),
                'm' | 'n' => f.set(Flags::NEWLINE),
                'p' => {
                    f.set(Flags::NLSTOP);
                    f.clear(Flags::NLANCH);
                }
                'q' => {
                    f.set(Flags::QUOTE);
                    f.clear(Flags::ADVANCED);
                }
                's' => f.clear(Flags::NEWLINE),
                't' => f.clear(Flags::EXPANDED),
                'w' => {
                    f.clear(Flags::NLSTOP);
                    f.set(Flags::NLANCH);
                }
                'x' => f.set(Flags::EXPANDED),
                _ => return Err(Error::Option),
            }
        }
        if !self.eat(")") {
            return Err(Error::Option);
        }
        if self.flags.has(Flags::QUOTE) {
            self.flags.clear(Flags::EXPANDED | Flags::NEWLINE);
        }
        Ok(())
    }

    /// Goes to the next token.
    pub(crate) fn advance(&mut self) -> Lexed<()> {
        self.last = self.next;
        self.next = loop {
            // `None` is a comment.
            if let Some(t) = self.token()? {
                break t;
            }
        };
        Ok(())
    }

    fn token(&mut self) -> Lexed<Option<Token>> {
        use Within::{Basic, BasicBound, Brackets, Extended, ExtendedBound, Name, Quoted};
        let free = matches!(self.within, Extended | Basic | ExtendedBound | BasicBound);
        if free && self.flags.has(Flags::EXPANDED) {
            self.skip();
        }
        let Some(c) = self.take() else {
            return match self.within {
                Extended | Basic | Quoted => Ok(Some(Token::End)),
                ExtendedBound | BasicBound => Err(Error::Brace),
                Brackets | Name(_) => Err(Error::Bracket),
            };
        };
        let plain = Token::Plain(c);
        let within = self.within;
        let ch = char::from_u32(c).unwrap_or(char::REPLACEMENT_CHARACTER);
        Ok(Some(match within {
            Quoted => plain,
            Extended => return self.extended(c, ch),
            Basic => self.basic(c, ch)?,
            ExtendedBound | BasicBound => self.bound(ch)?,
            Brackets => self.bracketed(c, ch)?,
            Name(end) if ch == end && self.eat("]") => {
                self.within = Brackets;
                Token::EndName
            }
            Name(_) => plain,
        }))
    }

    fn bound(&mut self, c: char) -> Lexed<Token> {
        let extended = self.within == Within::ExtendedBound;
        match c {
            '0'..='9' => Ok(Token::Digit(c as u32 - '0' as u32)),
            ',' => Ok(Token::Comma),
            '}' if extended => {
                self.within = Within::Extended;
                let greedy = !self.reluctant();
                Ok(Token::EndBound { greedy })
            }
            '\\' if !extended && self.eat("}") => {
                self.within = Within::Basic;
                Ok(Token::EndBound { greedy: true })
            }
            _ => Err(Error::Count),
        }
    }

    /// Steps over the `?` that makes a quantifier prefer few.
    fn reluctant(&mut self) -> bool {
        self.flags.has(Flags::ADVF) && self.eat("?")
    }

    fn bracketed(&mut self, c: u32, ch: char) -> Lexed<Token> {
        let first = matches!(self.last, Token::Bracket { .. });
        match ch {
            ']' if !first => {
                self.within = self.whole();
                Ok(Token::EndBracket)
            }
            '\\' if self.flags.has(Flags::ADVF) => {
                if self.ended() {
                    return Err(Error::Escape);
                }
                match self.escape()? {
                    t @ (Token::Plain(_) | Token::In(_) | Token::NotIn(_)) => Ok(t),
                    _ => Err(Error::Escape),
                }
            }
            '-' if !first && !self.follows("]") => Ok(Token::Range),
            '[' => {
                let (end, token) = match self.peek(0) {
                    None if self.ended() => return Err(Error::Bracket),
                    Some('.') => ('.', Token::Element),
                    Some('=') => ('=', Token::Equivalents),
                    Some(':') => (':', Token::Class),
                    _ => return Ok(Token::Plain(c)),
                };
                self.at += 1;
                self.within = Within::Name(end);
                Ok(token)
            }
            _ => Ok(Token::Plain(c)),
        }
    }

    /// `[`, or the older way to write `\m` and `\M`.
    fn bracket(&mut self) -> Token {
        if self.eat("[:<:]]") {
            return Token::WordStart;
        }
        if self.eat("[:>:]]") {
            return Token::WordEnd;
        }
        self.within = Within::Brackets;
        let negated = self.eat("^");
        Token::Bracket { negated }
    }

    fn quantifier(&mut self, min: u16, max: Option<u16>) -> Token {
        let greedy = !self.reluctant();
        Token::Repeat { min, max, greedy }
    }

    fn extended(&mut self, c: u32, ch: char) -> Lexed<Option<Token>> {
        Ok(Some(match ch {
            '|' => Token::Or,
            '*' => self.quantifier(0, None),
            '+' => self.quantifier(1, None),
            '?' => self.quantifier(0, Some(1)),
            '{' => {
                if self.flags.has(Flags::EXPANDED) {
                    self.skip();
                }
                if !self.peek(0).is_some_and(|c| c.is_ascii_digit()) {
                    return Ok(Some(Token::Plain(c)));
                }
                self.within = Within::ExtendedBound;
                Token::Bound
            }
            '(' if self.flags.has(Flags::ADVF) && self.eat("?") => return self.special(),
            '(' => Token::Open { capture: true },
            ')' => Token::Close,
            '[' => self.bracket(),
            '.' => Token::Any,
            '^' => Token::LineStart,
            '$' => Token::LineEnd,
            '\\' if self.ended() => return Err(Error::Escape),
            '\\' if self.flags.has(Flags::ADVF) => self.escape()?,
            '\\' => Token::Plain(self.take().unwrap_or_default()),
            _ => Token::Plain(c),
        }))
    }

    /// What `(?` begins; `None` for a comment, which is stepped over.
    fn special(&mut self) -> Lexed<Option<Token>> {
        let look = |ahead, positive| Ok(Some(Token::Look { ahead, positive }));
        if self.eat(":") {
            return Ok(Some(Token::Open { capture: false }));
        }
        if self.eat("#") {
            while !self.ended() && self.take() != Some(')'.into()) {}
            return Ok(None);
        }
        for (text, ahead, positive) in [
            ("=", true, true),
            ("!", true, false),
            ("<=", false, true),
            ("<!", false, false),
        ] {
            if self.eat(text) {
                return look(ahead, positive);
            }
        }
        Err(Error::Repeat)
    }

    fn basic(&mut self, c: u32, ch: char) -> Lexed<Token> {
        let starts = matches!(self.last, Token::Start | Token::Open { .. });
        let plain = Ok(Token::Plain(c));
        match ch {
            '*' if starts || self.last == Token::LineStart => plain,
            '*' => Ok(Token::Repeat {
                min: 0,
                max: None,
                greedy: true,
            }),
            '[' => Ok(self.bracket()),
            '.' => Ok(Token::Any),
            '^' if starts => Ok(Token::LineStart),
            '$' => {
                if self.flags.has(Flags::EXPANDED) {
                    self.skip();
                }
                if self.ended() || self.follows("\\)") {
                    return Ok(Token::LineEnd);
                }
                plain
            }
            '\\' => {
                let c = self.take().ok_or(Error::Escape)?;
                Ok(match char::from_u32(c) {
                    Some('{') => {
                        self.within = Within::BasicBound;
                        Token::Bound
                    }
                    Some('(') => Token::Open { capture: true },
                    Some(')') => Token::Close,
                    Some('<') => Token::WordStart,
                    Some('>') => Token::WordEnd,
                    Some(d @ '1'..='9') => Token::Backref(d as u32 - '0' as u32),
                    _ => Token::Plain(c),
                })
            }
            _ => plain,
        }
    }

    /// Steps over the space and comments of an expanded pattern.
    fn skip(&mut self) {
        let space = |c: char| matches!(c, '\t'..='\r' | ' ');
        loop {
            while self.peek(0).is_some_and(space) {
                self.at += 1;
            }
            if !self.follows("#") {
                return;
            }
            while !self.ended() && self.peek(0) != Some('\n') {
                self.at += 1;
            }
        }
    }

    /// The characters of a name in brackets, stepped over with its end. An
    /// empty one is its end, which names nothing.
    pub(crate) fn name(&mut self) -> Lexed<&'a [u32]> {
        let from = self.at;
        self.advance()?;
        let mut to = self.at;
        while matches!(self.next, Token::Plain(_)) {
            to = self.at;
            self.advance()?;
        }
        self.advance()?;
        Ok(&self.pattern[from..to])
    }
}
