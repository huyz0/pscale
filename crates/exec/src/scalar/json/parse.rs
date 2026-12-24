//! `json_in` and `jsonb_in`.

use super::lex::{Lexer, Token};
use super::print::{bracket, print_string};
use crate::error::{ExecError, Result, SqlState};
use crate::func::kernel::Out;
use crate::types::jsonb::{Builder, Item, MAX_DEPTH, Shape};

/// What is made of a text while it is parsed. A string comes as part of the
/// text, or, if it had escapes, as bytes that do not last.
pub(super) trait Sink<'a> {
    fn begin(&mut self, shape: Shape) -> Result<()>;
    fn end(&mut self, shape: Shape);
    /// A key.
    fn key(&mut self, lexer: &Lexer<'a>) -> Result<()> {
        self.string(lexer)
    }
    /// A string, or a key where they are the same.
    fn string(&mut self, lexer: &Lexer<'a>) -> Result<()>;
    fn number(&mut self, text: &'a [u8]) -> Result<()>;
    fn word(&mut self, word: Token) -> Result<()>;
}

/// `54001`: nested deeper than a value may be.
#[cold]
pub(crate) fn too_deep() -> ExecError {
    ExecError::new(SqlState::StatementTooComplex, "stack depth limit exceeded")
        .with_hint(crate::error::STACK_HINT)
}

/// Whether each container around a place is an object, a bit each; none of
/// it is allocated but for documents nested deeper than most ever are.
#[derive(Default)]
struct Nest {
    /// Of the last containers, the innermost lowest.
    bits: u64,
    /// Of 64 containers each before those.
    outer: Vec<u64>,
    depth: usize,
}

impl Nest {
    #[inline]
    fn push(&mut self, object: bool) {
        if self.depth > 0 && self.depth.is_multiple_of(64) {
            self.outer.push(self.bits);
        }
        self.bits = self.bits << 1 | u64::from(object);
        self.depth += 1;
    }

    #[inline]
    fn pop(&mut self) {
        self.depth -= 1;
        self.bits >>= 1;
        if self.depth.is_multiple_of(64) {
            self.bits = self.outer.pop().unwrap_or(0);
        }
    }

    /// Whether the innermost is an object.
    #[inline]
    fn last(&self) -> Option<bool> {
        (self.depth > 0).then_some(self.bits & 1 == 1)
    }
}

/// `pg_parse_json`, which keeps its place in containers itself.
pub(super) fn parse<'a>(lexer: &mut Lexer<'a>, sink: &mut impl Sink<'a>) -> Result<()> {
    let mut around = Nest::default();
    lexer.next()?;
    'value: loop {
        // A value begins here.
        let token = lexer.token;
        match token {
            Token::ObjectStart | Token::ArrayStart => {
                if around.depth == MAX_DEPTH {
                    return Err(too_deep());
                }
                let object = token == Token::ObjectStart;
                sink.begin(if object { Shape::Object } else { Shape::Array })?;
                around.push(object);
                lexer.next()?;
                match (object, lexer.token) {
                    (true, Token::String) => {
                        key(lexer, sink)?;
                        continue 'value;
                    }
                    (true, Token::ObjectEnd) | (false, Token::ArrayEnd) => {}
                    (true, _) => return Err(lexer.unexpected("string or \"}\"")),
                    (false, _) => continue 'value,
                }
            }
            Token::String => {
                sink.string(lexer)?;
                lexer.next()?;
            }
            Token::Number => {
                let text = lexer.bytes();
                // A wrong token behind a number is reported before it.
                lexer.next()?;
                sink.number(text)?;
            }
            Token::True | Token::False | Token::Null => {
                sink.word(token)?;
                lexer.next()?;
            }
            _ => return Err(lexer.unexpected("JSON value")),
        }
        // A value ended, or its container has none.
        while let Some(object) = around.last() {
            match (object, lexer.token) {
                (true, Token::Comma) => {
                    lexer.next()?;
                    if lexer.token != Token::String {
                        return Err(lexer.unexpected("string"));
                    }
                    key(lexer, sink)?;
                    continue 'value;
                }
                (false, Token::Comma) => {
                    lexer.next()?;
                    continue 'value;
                }
                (true, Token::ObjectEnd) | (false, Token::ArrayEnd) => {
                    around.pop();
                    sink.end(if object { Shape::Object } else { Shape::Array });
                    lexer.next()?;
                }
                (true, _) => return Err(lexer.unexpected("\",\" or \"}\"")),
                (false, _) => return Err(lexer.unexpected("\",\" or \"]\"")),
            }
        }
        return match lexer.token {
            Token::End => Ok(()),
            _ => Err(lexer.unexpected("end of input")),
        };
    }
}

/// A key and the colon behind it; the value's first token is next.
#[inline]
fn key<'a>(lexer: &mut Lexer<'a>, sink: &mut impl Sink<'a>) -> Result<()> {
    sink.key(lexer)?;
    lexer.next()?;
    if lexer.token != Token::Colon {
        return Err(lexer.unexpected("\":\""));
    }
    lexer.next()
}

/// Makes nothing.
struct Nothing;

impl<'a> Sink<'a> for Nothing {
    fn begin(&mut self, _: Shape) -> Result<()> {
        Ok(())
    }
    fn end(&mut self, _: Shape) {}
    fn string(&mut self, _: &Lexer<'a>) -> Result<()> {
        Ok(())
    }
    fn number(&mut self, _: &'a [u8]) -> Result<()> {
        Ok(())
    }
    fn word(&mut self, _: Token) -> Result<()> {
        Ok(())
    }
}

impl<'a> Sink<'a> for Builder<'a, '_> {
    #[inline]
    fn begin(&mut self, shape: Shape) -> Result<()> {
        Builder::begin(self, shape)
    }

    #[inline]
    fn end(&mut self, _: Shape) {
        Builder::end(self);
    }

    #[inline]
    fn string(&mut self, lexer: &Lexer<'a>) -> Result<()> {
        match lexer.string() {
            Ok(part) => self.item(Item::string(part)),
            Err(text) => self.copy(Item::string(text)),
        }
    }

    #[inline]
    fn number(&mut self, text: &'a [u8]) -> Result<()> {
        Builder::number(self, text)
    }

    #[inline]
    fn word(&mut self, word: Token) -> Result<()> {
        self.item(match word {
            Token::Null => Item::NULL,
            word => Item::bool(word == Token::True),
        })
    }
}

/// `json_in`: whether `text` is JSON, which is then the value.
pub(crate) fn check(text: &[u8]) -> Result<()> {
    parse(&mut Lexer::new(text, false), &mut Nothing)
}

/// `jsonb_in`: notes the document that `text` is in an empty builder.
pub(crate) fn to_jsonb<'a>(text: &'a [u8], builder: &mut Builder<'a, '_>) -> Result<()> {
    let parsed = parse(&mut Lexer::new(text, true), builder);
    if parsed.is_err() {
        builder.clear();
    }
    parsed
}

/// The same with every escape resolved, which not all can be.
pub(super) fn check_escapes(text: &[u8]) -> Result<()> {
    parse(&mut Lexer::new(text, true), &mut Nothing)
}

/// Writes a text again, without blanks and without the pairs of objects
/// whose value is null.
struct Stripped<'o, 'b> {
    out: &'o mut Out<'b>,
    /// Whether the container has something in it.
    any: bool,
    /// The key whose value is next: where it begins, with what stands
    /// before it, and what `any` was there.
    key: Option<(usize, bool)>,
}

impl Stripped<'_, '_> {
    /// Before a value, or a key.
    #[inline]
    fn next(&mut self) -> Result<()> {
        if self.key.take().is_none() && self.any {
            self.out.byte(b',')?;
        }
        self.any = true;
        Ok(())
    }
}

impl<'a> Sink<'a> for Stripped<'_, '_> {
    #[inline]
    fn begin(&mut self, shape: Shape) -> Result<()> {
        self.next()?;
        self.any = false;
        self.out.byte(bracket(shape, b"[{"))
    }

    #[inline]
    fn end(&mut self, shape: Shape) {
        self.out.buffer().push(bracket(shape, b"]}"));
        self.any = true;
    }

    #[inline]
    fn key(&mut self, lexer: &Lexer<'a>) -> Result<()> {
        let before = (self.out.len(), self.any);
        self.string(lexer)?;
        self.key = Some(before);
        self.out.byte(b':')
    }

    #[inline]
    fn string(&mut self, lexer: &Lexer<'a>) -> Result<()> {
        self.next()?;
        match lexer.string() {
            // Nothing in it needs an escape.
            Ok(_) => self.out.put(lexer.bytes()),
            Err(s) => print_string(s, self.out),
        }
    }

    #[inline]
    fn number(&mut self, text: &'a [u8]) -> Result<()> {
        self.next()?;
        self.out.put(text)
    }

    #[inline]
    fn word(&mut self, word: Token) -> Result<()> {
        if word == Token::Null
            && let Some((at, any)) = self.key.take()
        {
            self.out.cut(at);
            self.any = any;
            return Ok(());
        }
        self.next()?;
        self.out.put(match word {
            Token::Null => b"null",
            Token::True => b"true",
            _ => b"false",
        })
    }
}

/// `json_strip_nulls`.
pub(crate) fn strip_nulls(text: &[u8], out: &mut Out<'_>) -> Result<()> {
    // What is written is never longer.
    out.spare(text.len())?;
    let mut stripped = Stripped {
        out,
        any: false,
        key: None,
    };
    parse(&mut Lexer::new(text, true), &mut stripped)
}
