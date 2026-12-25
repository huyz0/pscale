//! The strings of a document, and what else it has, one after the other: `iterate_json_values`
//! and `iterate_jsonb_values`.

use super::lex::{Lexer, Token};
use super::parse::{Sink, parse};
use super::print::print_scalar;
use crate::error::{ExecError, Result, SqlState};
use crate::func::kernel::Out;
use crate::types::jsonb::{self, JsonbRef, Shape, Tag, Walk};

/// Which parts of a document count.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Parts {
    strings: bool,
    numbers: bool,
    booleans: bool,
    keys: bool,
}

/// What takes a part; `None` stands for one that does not count.
type Take<'t> = dyn FnMut(Option<&[u8]>) -> Result<()> + 't;

impl Parts {
    /// The strings that are no keys.
    pub(crate) const STRINGS: Parts = Parts {
        strings: true,
        numbers: false,
        booleans: false,
        keys: false,
    };

    /// Those that the names in `filter` say (`parse_jsonb_index_flags`).
    pub(crate) fn named(filter: JsonbRef<'_>) -> Result<Parts> {
        let wrong = |message: String| {
            let hint =
                "Possible values are: \"string\", \"numeric\", \"boolean\", \"key\", and \"all\".";
            Err(ExecError::new(SqlState::InvalidParameterValue, message).with_hint(hint))
        };
        if filter.shape() == Shape::Object {
            let message = "wrong flag type, only arrays and scalars are allowed";
            return Err(ExecError::new(SqlState::InvalidParameterValue, message));
        }
        let mut parts = Parts::default();
        for flag in filter.values() {
            if flag.container().is_some() {
                let message = "unexpected end of flag array";
                return Err(ExecError::new(SqlState::InternalError, message));
            }
            if flag.tag != Tag::String {
                return wrong("flag array element is not a string".into());
            }
            match &flag.bytes.to_ascii_lowercase()[..] {
                b"all" => {
                    parts = Parts {
                        strings: true,
                        numbers: true,
                        booleans: true,
                        keys: true,
                    }
                }
                b"key" => parts.keys = true,
                b"string" => parts.strings = true,
                b"numeric" => parts.numbers = true,
                b"boolean" => parts.booleans = true,
                _ => {
                    let flag = String::from_utf8_lossy(flag.bytes);
                    return wrong(format!("wrong flag in flag array: \"{flag}\""));
                }
            }
        }
        Ok(parts)
    }

    /// Gives `take` those of a `json`.
    pub(crate) fn of_json(self, text: &[u8], take: &mut Take<'_>) -> Result<()> {
        parse(
            &mut Lexer::new(text, true),
            &mut Chosen { parts: self, take },
        )
    }

    /// Gives `take` those of a `jsonb`.
    pub(crate) fn of_jsonb(self, of: JsonbRef<'_>, take: &mut Take<'_>) -> Result<()> {
        let mut number = Out::new(None);
        for token in Walk::new(of) {
            match token {
                jsonb::Token::Key(key) if self.keys => take(Some(key))?,
                jsonb::Token::Scalar(item) => match item.tag {
                    Tag::String if self.strings => take(Some(item.bytes))?,
                    Tag::True if self.booleans => take(Some(b"true"))?,
                    Tag::False if self.booleans => take(Some(b"false"))?,
                    tag if tag.is_number() && self.numbers => {
                        number.clear();
                        print_scalar(item, &mut number)?;
                        take(Some(number.written()))?;
                    }
                    _ => take(None)?,
                },
                _ => take(None)?,
            }
        }
        Ok(())
    }
}

/// Passes on the parts of a text that count.
struct Chosen<'s, 't> {
    parts: Parts,
    take: &'s mut Take<'t>,
}

impl<'a> Sink<'a> for Chosen<'_, '_> {
    fn begin(&mut self, _: Shape) -> Result<()> {
        (self.take)(None)
    }

    fn end(&mut self, _: Shape) {}

    fn key(&mut self, lexer: &Lexer<'a>) -> Result<()> {
        match lexer.string() {
            Ok(s) | Err(s) if self.parts.keys => (self.take)(Some(s)),
            _ => (self.take)(None),
        }
    }

    fn string(&mut self, lexer: &Lexer<'a>) -> Result<()> {
        match lexer.string() {
            Ok(s) | Err(s) if self.parts.strings => (self.take)(Some(s)),
            _ => (self.take)(None),
        }
    }

    fn number(&mut self, text: &'a [u8]) -> Result<()> {
        match self.parts.numbers {
            true => (self.take)(Some(text)),
            false => (self.take)(None),
        }
    }

    fn word(&mut self, word: Token) -> Result<()> {
        match word {
            Token::True if self.parts.booleans => (self.take)(Some(b"true")),
            Token::False if self.parts.booleans => (self.take)(Some(b"false")),
            _ => (self.take)(None),
        }
    }
}
