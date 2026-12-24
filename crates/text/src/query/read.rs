//! Reads a query as people write it.

use super::Operator;
use super::tree::Tree;
use crate::dictionary::{Configuration, Read, Room};
use crate::parser::Watch;
use crate::refused::{LIMIT, PARAMETER, Refused, SYNTAX, TOO_DEEP, refused};
use crate::vector::{Fault, LAST_PLACE, Lexer, is_operator, is_space};

/// The most operators that can wait for their right side in one pair of
/// parentheses.
const WAITING: usize = 32;

/// What Postgres has a notice for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Notice {
    /// The text has no words.
    pub empty: bool,
    /// All words are stop words.
    pub only_stops: bool,
    /// A word was left out for its length.
    pub long: bool,
}

/// Why no query came of a text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failed<S> {
    /// It is none.
    Refused(Refused),
    /// The watch said to stop.
    Stopped(S),
}

impl<S> From<Refused> for Failed<S> {
    fn from(refused: Refused) -> Self {
        Self::Refused(refused)
    }
}

/// What makes words of what stands between operators.
trait Words {
    type Stop;
    fn push(
        &mut self,
        tree: &mut Tree,
        word: &str,
        flags: u8,
        text: &str,
    ) -> Result<(), Failed<Self::Stop>>;
}

/// Each word is as it stands.
struct Exact;

impl Words for Exact {
    type Stop = std::convert::Infallible;

    fn push(
        &mut self,
        tree: &mut Tree,
        word: &str,
        flags: u8,
        text: &str,
    ) -> Result<(), Failed<Self::Stop>> {
        Ok(tree.word(word, flags, text)?)
    }
}

/// A configuration reads it, and words that it cuts it into are joined.
struct Morphed<'r, W> {
    configuration: Configuration,
    by: Operator,
    room: &'r mut Room,
    watch: W,
    long: bool,
    /// How many words it has read since the watch was asked, long ones as more.
    turns: usize,
}

/// After how many words, however short, the watch is asked.
const WORDS: usize = 1 << 10;
/// How deep parentheses go. Postgres refuses fewer, for its stack.
const DEEP: usize = 1 << 16;

impl<W: Watch> Words for Morphed<'_, W> {
    type Stop = W::Stop;

    fn push(
        &mut self,
        tree: &mut Tree,
        word: &str,
        flags: u8,
        text: &str,
    ) -> Result<(), Failed<Self::Stop>> {
        // The parser counts anew for each word.
        self.turns += 1 + word.len() / 64;
        if self.turns >= WORDS {
            self.turns = 0;
            self.watch.go_on().map_err(Failed::Stopped)?;
        }
        let mut reader = self.configuration.read(word, self.room, &mut self.watch);
        // The place of the last word read, and that of the last one that is in,
        // which may still be to be joined with those before.
        let (mut place, mut last, mut apart) = (0u32, 0u32, false);
        while let Some((_, read)) = reader.read().map_err(Failed::Stopped)? {
            let lexeme = match read {
                Read::TooLong => {
                    self.long = true;
                    continue;
                }
                Read::Stop => {
                    place = place.saturating_add(1);
                    continue;
                }
                Read::Lexeme(lexeme) => lexeme,
            };
            place = place.saturating_add(1);
            let at = place.min(u32::from(LAST_PLACE));
            if at == last {
                // Those past the last place there is are all at it.
                tree.word(lexeme, flags, text)?;
                tree.operator(Operator::And, 0);
                continue;
            }
            if apart {
                tree.operator(self.by, 1);
            }
            // Stop words between two others keep their places.
            while last > 0 && last + 1 < at {
                tree.stop();
                tree.operator(self.by, 1);
                last += 1;
            }
            tree.word(lexeme, flags, text)?;
            (apart, last) = (last > 0, at);
        }
        if apart {
            tree.operator(self.by, 1);
        }
        if last == 0 {
            tree.stop();
        }
        Ok(())
    }
}

/// Operators that wait for their right side.
#[derive(Default)]
struct Waiting {
    operators: Vec<(Operator, i16)>,
    /// Where those in each open pair of parentheses start.
    open: Vec<usize>,
}

impl Waiting {
    fn start(&self) -> usize {
        self.open.last().copied().unwrap_or(0)
    }

    /// Gives those their sides that bind tighter than `than`.
    fn settle(&mut self, tree: &mut Tree, than: Operator) {
        while self.operators.len() > self.start() {
            let (last, distance) = self.operators[self.operators.len() - 1];
            // Those of the same kind go from left to right, but `!`.
            let first = if than == Operator::Not {
                than.binding() < last.binding()
            } else {
                than.binding() <= last.binding()
            };
            if !first {
                break;
            }
            self.operators.pop();
            tree.operator(last, distance);
        }
    }

    fn push(&mut self, tree: &mut Tree, operator: Operator, distance: i16) -> Result<(), Refused> {
        self.settle(tree, operator);
        if self.operators.len() - self.start() >= WAITING {
            return Err(refused(LIMIT, "tsquery is too complex"));
        }
        self.operators.push((operator, distance));
        Ok(())
    }
}

/// Reads the text form of a value, whose words are lexemes.
pub fn read(text: &str, out: &mut Vec<u8>) -> Result<Notice, Refused> {
    match standard(text, &mut Exact, out) {
        Ok(notice) => Ok(notice),
        Err(Failed::Refused(refused)) => Err(refused),
        Err(Failed::Stopped(never)) => match never {},
    }
}

/// Reads a query with operators, whose words `configuration` reads:
/// `to_tsquery`.
pub fn read_with<W: Watch>(
    configuration: Configuration,
    text: &str,
    room: &mut Room,
    watch: W,
    out: &mut Vec<u8>,
) -> Result<Notice, Failed<W::Stop>> {
    let mut words = morphed(configuration, Operator::Phrase, room, watch);
    let notice = standard(text, &mut words, out)?;
    Ok(Notice {
        long: words.long,
        ..notice
    })
}

/// Reads a text all of whose words a row is to have, in any order or as a
/// phrase: `plainto_tsquery` and `phraseto_tsquery`.
pub fn read_plain<W: Watch>(
    configuration: Configuration,
    text: &str,
    phrase: bool,
    room: &mut Room,
    watch: W,
    out: &mut Vec<u8>,
) -> Result<Notice, Failed<W::Stop>> {
    let by = if phrase {
        Operator::Phrase
    } else {
        Operator::And
    };
    let mut words = morphed(configuration, by, room, watch);
    let mut tree = Tree::default();
    if !text.is_empty() {
        words.push(&mut tree, text, 0, text)?;
    }
    let notice = tree.finish(out)?;
    Ok(Notice {
        long: words.long,
        ..notice
    })
}

/// Reads what a user of a search engine would write: `websearch_to_tsquery`.
pub fn read_web<W: Watch>(
    configuration: Configuration,
    text: &str,
    room: &mut Room,
    watch: W,
    out: &mut Vec<u8>,
) -> Result<Notice, Failed<W::Stop>> {
    let mut words = morphed(configuration, Operator::Phrase, room, watch);
    let notice = web(text, &mut words, out)?;
    Ok(Notice {
        long: words.long,
        ..notice
    })
}

fn morphed<W: Watch>(
    configuration: Configuration,
    by: Operator,
    room: &mut Room,
    watch: W,
) -> Morphed<'_, W> {
    Morphed {
        configuration,
        by,
        room,
        watch,
        long: false,
        turns: 0,
    }
}

fn lexer(text: &str, web: bool) -> Lexer<'_> {
    Lexer {
        text: text.as_bytes(),
        at: 0,
        query: true,
        web,
    }
}

fn syntax(text: &str) -> Refused {
    Fault::Syntax.of("tsquery", text)
}

/// A word between operators. The lexer goes from character to character.
fn utf8<'a>(word: &'a [u8], text: &str) -> Result<&'a str, Refused> {
    str::from_utf8(word).map_err(|_| syntax(text))
}

fn standard<M: Words>(
    text: &str,
    words: &mut M,
    out: &mut Vec<u8>,
) -> Result<Notice, Failed<M::Stop>> {
    let mut lexer = lexer(text, false);
    let (mut tree, mut waiting) = (Tree::default(), Waiting::default());
    let (mut word, mut first) = (vec![], true);
    // Each turn reads a word with what is before it, and what is after it.
    'word: loop {
        let byte = lexer.text.get(lexer.at).copied();
        match byte {
            Some(b'!') => {
                waiting.push(&mut tree, Operator::Not, 0)?;
                (lexer.at, first) = (lexer.at + 1, false);
                continue;
            }
            Some(b'(') => {
                if waiting.open.len() == DEEP {
                    return Err(refused(TOO_DEEP, "stack depth limit exceeded").into());
                }
                waiting.open.push(waiting.operators.len());
                (lexer.at, first) = (lexer.at + 1, false);
                continue;
            }
            Some(b':') => return Err(syntax(text).into()),
            Some(byte) if is_space(byte) => {
                lexer.at += 1;
                continue;
            }
            _ => {}
        }
        word.clear();
        let found = lexer.next(&mut word, &mut vec![]);
        if !found.map_err(|fault| fault.of("tsquery", text))? {
            if first {
                break;
            }
            let what = format!("no operand in tsquery: \"{text}\"");
            return Err(refused(SYNTAX, what).into());
        }
        first = false;
        let flags = modifiers(&mut lexer);
        words.push(&mut tree, utf8(&word, text)?, flags, text)?;
        loop {
            let byte = lexer.text.get(lexer.at).copied();
            let (operator, distance) = match byte {
                None if waiting.open.is_empty() => break 'word,
                Some(b'&') => (Operator::And, 0),
                Some(b'|') => (Operator::Or, 0),
                Some(b'<') => match apart(&mut lexer)? {
                    Some(distance) => (Operator::Phrase, distance),
                    None => return Err(syntax(text).into()),
                },
                Some(b')') if !waiting.open.is_empty() => {
                    waiting.settle(&mut tree, Operator::Or);
                    waiting.open.pop();
                    lexer.at += 1;
                    continue;
                }
                Some(byte) if is_space(byte) => {
                    lexer.at += 1;
                    continue;
                }
                _ => return Err(syntax(text).into()),
            };
            lexer.at += 1;
            waiting.push(&mut tree, operator, distance)?;
            break;
        }
    }
    waiting.settle(&mut tree, Operator::Or);
    Ok(tree.finish(out)?)
}

/// The weights and the star after a word.
fn modifiers(lexer: &mut Lexer<'_>) -> u8 {
    let mut flags = 0;
    if lexer.text.get(lexer.at) == Some(&b':') {
        lexer.at += 1;
        while let Some(byte) = lexer.text.get(lexer.at) {
            flags |= match byte.to_ascii_lowercase() {
                b'a' => 8,
                b'b' => 4,
                b'c' => 2,
                b'd' => 1,
                b'*' => 16,
                _ => break,
            };
            lexer.at += 1;
        }
    }
    flags
}

/// The distance in `<->` or `<2>`, with the lexer left at the `>`. `None` if
/// this is no such operator; one at the end of a text is none either.
fn apart(lexer: &mut Lexer<'_>) -> Result<Option<i16>, Refused> {
    let rest = &lexer.text[lexer.at + 1..];
    let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
    let (distance, len) = match rest.first() {
        Some(b'-') => (1, 1),
        _ if digits > 0 => {
            let number = rest[..digits].iter().fold(0u32, |n, digit| {
                n.saturating_mul(10).saturating_add(u32::from(digit - b'0'))
            });
            (distance(i64::from(number))?, digits)
        }
        _ => return Ok(None),
    };
    if rest.get(len) != Some(&b'>') || rest.len() == len + 1 {
        return Ok(None);
    }
    lexer.at += 1 + len;
    Ok(Some(distance))
}

/// A distance, if there can be one so great.
pub(super) fn distance(distance: i64) -> Result<i16, Refused> {
    let most = LAST_PLACE as i16 + 1;
    match i16::try_from(distance) {
        Ok(distance) if (0..=most).contains(&distance) => Ok(distance),
        _ => Err(refused(
            PARAMETER,
            format!(
                "distance in phrase operator must be an integer value between zero and {most} inclusive"
            ),
        )),
    }
}

fn web<M: Words>(text: &str, words: &mut M, out: &mut Vec<u8>) -> Result<Notice, Failed<M::Stop>> {
    let mut lexer = lexer(text, true);
    let (mut tree, mut waiting) = (Tree::default(), Waiting::default());
    let (mut word, mut first) = (vec![], true);
    'word: loop {
        word.clear();
        match lexer.text.get(lexer.at).copied() {
            Some(b'-') => {
                waiting.push(&mut tree, Operator::Not, 0)?;
                (lexer.at, first) = (lexer.at + 1, false);
                continue;
            }
            Some(b'"') => {
                let rest = &lexer.text[lexer.at + 1..];
                let end = rest.iter().position(|b| *b == b'"');
                word.extend_from_slice(&rest[..end.unwrap_or(rest.len())]);
                lexer.at += 1 + word.len() + usize::from(end.is_some());
            }
            Some(byte) if is_operator(byte) => {
                (lexer.at, first) = (lexer.at + 1, false);
                continue;
            }
            Some(byte) if is_space(byte) => {
                lexer.at += 1;
                continue;
            }
            _ => {
                let found = lexer.next(&mut word, &mut vec![]);
                if !found.map_err(|fault| fault.of("tsquery", text))? {
                    if !first {
                        tree.stop();
                    }
                    break;
                }
            }
        }
        first = false;
        words.push(&mut tree, utf8(&word, text)?, 0, text)?;
        loop {
            match lexer.text.get(lexer.at) {
                None => break 'word,
                Some(_) if or(&lexer) => {
                    lexer.at += 2;
                    waiting.push(&mut tree, Operator::Or, 0)?;
                    break;
                }
                Some(byte) if is_operator(*byte) || is_space(*byte) => lexer.at += 1,
                Some(_) => {
                    waiting.push(&mut tree, Operator::And, 0)?;
                    break;
                }
            }
        }
    }
    waiting.settle(&mut tree, Operator::Or);
    Ok(tree.finish(out)?)
}

/// Whether the word `or` is here, with something after it.
fn or(lexer: &Lexer<'_>) -> bool {
    let Some(([a, b], rest)) = lexer.text[lexer.at..].split_first_chunk() else {
        return false;
    };
    let word = [a, b].map(u8::to_ascii_lowercase) == *b"or";
    let ends = |byte: &u8| !matches!(byte, b'-' | b'_') && !byte.is_ascii_alphanumeric();
    // Whatever comes right after it is passed over, one character.
    let after = rest.iter().skip(1).skip_while(|byte| **byte & 0xc0 == 0x80);
    word && rest.first().is_some_and(ends) && after.into_iter().any(|byte| !is_space(*byte))
}
