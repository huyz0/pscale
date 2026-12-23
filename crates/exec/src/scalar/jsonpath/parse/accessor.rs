//! What stands behind a value in a path: keys, subscripts, filters and
//! methods.

use super::Parser;
use crate::error::{Result, SqlState};
use crate::scalar::jsonpath::lex::{Tok, Word, invalid};
use crate::scalar::jsonpath::{Id, MAX_DEPTH, Method, Op, Path, TimeMethod, too_deep};
use crate::scalar::text::parse_int;
use crate::types::TypeKind;

impl Parser<'_> {
    pub(super) fn at_accessor(&self) -> bool {
        matches!(self.lex.tok, Tok::Char(b'.' | b'[' | b'?'))
    }

    /// `a` with every accessor behind it.
    pub(super) fn accessors(&mut self, a: Id) -> Result<Id> {
        if !self.at_accessor() {
            return Ok(a);
        }
        let mut last = a;
        while let Some(next) = self.path.nodes[last.0 as usize].next {
            last = next;
        }
        // A number is printed in parentheses before them.
        let number = matches!(self.path.nodes[a.0 as usize].op, Op::Number(..));
        let mut depth = self.depth(a) + u32::from(number);
        while self.at_accessor() {
            let next = self.accessor()?;
            depth = depth.max(self.depth(next));
            self.path.nodes[last.0 as usize].next = Some(next);
            last = next;
        }
        if depth > MAX_DEPTH {
            return Err(too_deep());
        }
        self.path.depths[a.0 as usize] = depth;
        Ok(a)
    }

    fn accessor(&mut self) -> Result<Id> {
        let kind = self.lex.tok;
        self.lex.next()?;
        match kind {
            Tok::Char(b'?') => {
                self.expect(Tok::Char(b'('))?;
                let a = self.within(Self::predicate)?;
                self.expect(Tok::Char(b')'))?;
                self.add(Op::Filter(a), &[a])
            }
            Tok::Char(b'[') => self.subscripts(),
            _ => self.member(),
        }
    }

    /// What is behind `[`.
    fn subscripts(&mut self) -> Result<Id> {
        if self.eat(Tok::Char(b'*'))? {
            self.expect(Tok::Char(b']'))?;
            return self.add(Op::AnyArray, &[]);
        }
        // Those of subscripts in these are done before these are.
        let (from, mut depth) = (self.path.open.len(), 0);
        loop {
            let a = self.within(Self::expr)?;
            depth = depth.max(self.depth(a));
            let b = match self.eat(Tok::Word(Word::To))? {
                true => Some(self.within(Self::expr)?),
                false => None,
            };
            depth = depth.max(b.map_or(0, |b| self.depth(b)));
            self.path.open.push((a, b));
            if !self.eat(Tok::Char(b','))? {
                break;
            }
        }
        self.expect(Tok::Char(b']'))?;
        let start = self.path.ranges.len() as u32;
        let Path { ranges, open, .. } = &mut *self.path;
        ranges.extend(open.drain(from..));
        let end = ranges.len() as u32;
        self.add_around(Op::Index(start, end), depth)
    }

    /// What is behind `.`.
    fn member(&mut self) -> Result<Id> {
        let word = match self.lex.tok {
            Tok::Char(b'*') => {
                self.lex.next()?;
                return self.add(Op::AnyKey, &[]);
            }
            Tok::Any => {
                self.lex.next()?;
                return self.levels();
            }
            Tok::Name | Tok::String => return self.named(Op::Key),
            Tok::Word(word) => word,
            _ => return Err(self.unexpected()),
        };
        let key = self.span();
        self.lex.next()?;
        // A method's name is one only before a parenthesis.
        let open = Tok::Char(b'(');
        let method = match word {
            _ if self.lex.tok != open => return self.add(Op::Key(key), &[]),
            Word::Abs => Method::Abs,
            Word::Size => Method::Size,
            Word::Type => Method::Type,
            Word::Floor => Method::Floor,
            Word::Double => Method::Double,
            Word::Ceiling => Method::Ceiling,
            Word::KeyValue => Method::KeyValue,
            Word::Bigint => Method::Bigint,
            Word::Boolean => Method::Boolean,
            Word::Date => Method::Date,
            Word::Integer => Method::Integer,
            Word::Number => Method::Number,
            Word::String => Method::String,
            Word::Decimal => return self.decimal(),
            Word::Datetime => return self.time(TimeMethod::Datetime),
            Word::Time => return self.time(TimeMethod::Time),
            Word::TimeTz => return self.time(TimeMethod::TimeTz),
            Word::Timestamp => return self.time(TimeMethod::Timestamp),
            Word::TimestampTz => return self.time(TimeMethod::TimestampTz),
            _ => return Err(self.unexpected()),
        };
        self.lex.next()?;
        self.expect(Tok::Char(b')'))?;
        self.add(Op::Method(method), &[])
    }

    /// The levels behind `**`.
    fn levels(&mut self) -> Result<Id> {
        if !self.eat(Tok::Char(b'{'))? {
            return self.add(Op::Any(0, Op::DEEPEST), &[]);
        }
        let from = self.level()?;
        let to = match self.eat(Tok::Word(Word::To))? {
            true => self.level()?,
            false => from,
        };
        self.expect(Tok::Char(b'}'))?;
        self.add(Op::Any(from, to), &[])
    }

    fn level(&mut self) -> Result<u32> {
        let level = match self.lex.tok {
            Tok::Int => {
                let digits = String::from_utf8_lossy(&self.lex.value);
                parse_int(&digits, TypeKind::Int4)? as u32
            }
            Tok::Word(Word::Last) => Op::DEEPEST,
            _ => return Err(self.unexpected()),
        };
        self.lex.next()?;
        Ok(level)
    }

    /// What is behind `.decimal`.
    fn decimal(&mut self) -> Result<Id> {
        self.lex.next()?;
        let (mut args, mut n) = ([None; 2], 0);
        if self.lex.tok != Tok::Char(b')') {
            loop {
                let sign = self.lex.tok;
                if let Tok::Char(b'+' | b'-') = sign {
                    self.lex.next()?;
                }
                if self.lex.tok != Tok::Int {
                    return Err(self.unexpected());
                }
                let a = self.number()?;
                let a = self.signed(sign == Tok::Char(b'-'), a)?;
                if let Some(arg) = args.get_mut(n) {
                    *arg = Some(a);
                }
                n += 1;
                if !self.eat(Tok::Char(b','))? {
                    break;
                }
            }
        }
        if self.lex.tok != Tok::Char(b')') {
            return Err(self.unexpected());
        }
        if n > args.len() {
            return Err(invalid(
                SqlState::SyntaxError,
                ".decimal() can only have an optional precision[,scale].",
            ));
        }
        self.lex.next()?;
        self.add(Op::Decimal(args[0], args[1]), &[])
    }

    /// What is behind the name of a method that makes a time.
    fn time(&mut self, method: TimeMethod) -> Result<Id> {
        self.lex.next()?;
        let arg = match (method, self.lex.tok) {
            (TimeMethod::Datetime, Tok::String) => Some(self.named(Op::String)?),
            (TimeMethod::Datetime, _) => None,
            (_, Tok::Int) => Some(self.number()?),
            _ => None,
        };
        self.expect(Tok::Char(b')'))?;
        self.add(Op::Time(method, arg), &[])
    }
}
