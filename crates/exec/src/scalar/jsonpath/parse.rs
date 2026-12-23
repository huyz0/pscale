//! `jsonpath_gram.y`: a path from its words. An error is at the first word
//! that no path goes on with, as it is in Postgres's.

mod accessor;

use super::lex::{Lexer, Tok, Word};
use super::print::priority;
use super::{Id, MAX_DEPTH, Node, Op, Path, Span, too_deep};
use crate::error::{ExecError, Result, SqlState};
use crate::expr::BinaryOp;
use crate::memory::MemoryBudget;
use crate::types::jsonb::number;

/// Bytes a path may take for each byte of its text.
const SIZE: usize = 2 * (size_of::<Node>() + size_of::<u32>());

/// The most digits a `numeric` has before its point.
const MOST_DIGITS: usize = 131_072;

/// What is read of an expression: a predicate has no value unless it is in
/// parentheses with an accessor behind it.
#[derive(Clone, Copy)]
enum Read {
    Value(Id),
    Predicate(Id),
}

/// The decimal digits of a hexadecimal, octal or binary number, of which
/// there may be as many as Postgres's `numeric` has.
fn decimal(digits: &[u8]) -> Result<Vec<u8>> {
    /// A digit of it.
    const UNIT: u64 = 1_000_000_000;
    let base = match digits[1] {
        b'x' | b'X' => 16,
        b'o' | b'O' => 8,
        _ => 2,
    };
    // The number, its last nine decimal digits first.
    let mut number = vec![0u32];
    let mut rest = digits[2..]
        .iter()
        .filter_map(|d| char::from(*d).to_digit(base));
    loop {
        // As many digits at a time as 28 bits have, or fewer.
        let (mut scale, mut add) = (1, 0);
        for d in rest.by_ref().take(28 / base.ilog2() as usize) {
            scale *= u64::from(base);
            add = add * u64::from(base) + u64::from(d);
        }
        if scale == 1 {
            break;
        }
        for unit in &mut number {
            let n = u64::from(*unit) * scale + add;
            (*unit, add) = ((n % UNIT) as u32, n / UNIT);
        }
        if add > 0 {
            number.push(add as u32);
        }
        // Longer ones are refused below, or here before that takes long.
        if number.len() > MOST_DIGITS / 9 + 1 {
            return Err(number::overflow());
        }
    }
    let mut out = String::new();
    for (i, unit) in number.iter().rev().enumerate() {
        out += &match i {
            0 => unit.to_string(),
            _ => format!("{unit:09}"),
        };
    }
    Ok(out.into_bytes())
}

struct Parser<'a> {
    lex: Lexer<'a>,
    /// What is read so far.
    path: &'a mut Path,
    /// How many brackets are open.
    open: u32,
    /// Whether to check regular expressions.
    check: bool,
    budget: Option<&'a MemoryBudget>,
}

impl Path {
    /// Reads what [`Path::accept`] wrote.
    pub(crate) fn read(&mut self, kept: &[u8], budget: Option<&MemoryBudget>) -> Result<()> {
        self.parse(kept, false, budget)
    }

    /// `parsejsonpath`, with the path's regular expressions if they are to be
    /// checked. What it held before is forgotten but for the memory, which
    /// counts against `budget`.
    pub(super) fn parse(
        &mut self,
        text: &[u8],
        check: bool,
        budget: Option<&MemoryBudget>,
    ) -> Result<()> {
        if let Some(budget) = budget {
            let size = text.len().saturating_mul(SIZE);
            let held = self.held.get_or_insert_with(|| budget.reservation());
            held.resize(size.max(held.bytes()))?;
        }
        self.nodes.clear();
        self.depths.clear();
        self.bytes.clear();
        self.ranges.clear();
        self.open.clear();
        let value = std::mem::take(&mut self.value);
        let mut p = Parser {
            lex: Lexer::new(text, value),
            path: self,
            open: 0,
            check,
            budget,
        };
        let first = p.root()?;
        self.value = p.lex.value;
        self.first = first;
        Ok(())
    }
}

impl Parser<'_> {
    /// `result`
    fn root(&mut self) -> Result<Id> {
        self.lex.next()?;
        if self.lex.tok == Tok::End {
            let text = String::from_utf8_lossy(self.lex.text);
            let message = format!("invalid input syntax for type jsonpath: \"{text}\"");
            return Err(ExecError::new(SqlState::InvalidTextRepresentation, message));
        }
        self.path.lax = self.lex.tok != Tok::Word(Word::Strict);
        if let Tok::Word(Word::Strict | Word::Lax) = self.lex.tok {
            self.lex.next()?;
        }
        let (Read::Value(first) | Read::Predicate(first)) = self.either()?;
        match self.lex.tok {
            Tok::End => Ok(first),
            _ => Err(self.unexpected()),
        }
    }

    #[cold]
    fn unexpected(&self) -> ExecError {
        self.lex.error("syntax error")
    }

    /// Goes past a word that has to be here.
    fn expect(&mut self, tok: Tok) -> Result<()> {
        match self.lex.tok == tok {
            true => self.lex.next(),
            false => Err(self.unexpected()),
        }
    }

    /// Goes past a word if it is here.
    fn eat(&mut self, tok: Tok) -> Result<bool> {
        let here = self.lex.tok == tok;
        if here {
            self.lex.next()?;
        }
        Ok(here)
    }

    fn depth(&self, id: Id) -> u32 {
        self.path.depths[id.0 as usize]
    }

    /// Adds a part that has `inner` in it.
    fn add(&mut self, op: Op, inner: &[Id]) -> Result<Id> {
        let depth = inner.iter().map(|i| self.depth(*i)).max();
        self.add_around(op, depth.unwrap_or(0))
    }

    /// Adds a part around others that nest so deep.
    fn add_around(&mut self, op: Op, depth: u32) -> Result<Id> {
        let depth = 1 + depth;
        if depth > MAX_DEPTH {
            return Err(too_deep());
        }
        let id = Id(self.path.nodes.len() as u32);
        self.path.nodes.push(Node { op, next: None });
        self.path.depths.push(depth);
        Ok(id)
    }

    /// The value of the word here, among the path's bytes.
    fn span(&mut self) -> Span {
        let from = self.path.bytes.len() as u32;
        self.path.bytes.extend_from_slice(&self.lex.value);
        Span(from, self.path.bytes.len() as u32)
    }

    /// A string, a variable or a key that is the word here.
    fn named(&mut self, op: impl Fn(Span) -> Op) -> Result<Id> {
        let span = self.span();
        let id = self.add(op(span), &[])?;
        self.lex.next()?;
        Ok(id)
    }

    /// The number that is the word here, as `numeric_in` reads it.
    fn number(&mut self) -> Result<Id> {
        let from = self.path.bytes.len() as u32;
        let digits = &mut self.lex.value;
        let tag = match &digits[..] {
            [b'0', b'x' | b'X' | b'o' | b'O' | b'b' | b'B', ..] => {
                number::read(&decimal(digits)?, &mut self.path.bytes)?
            }
            _ => {
                digits.retain(|b| *b != b'_');
                number::read(digits, &mut self.path.bytes)?
            }
        };
        let span = Span(from, self.path.bytes.len() as u32);
        let id = self.add(Op::Number(tag, span), &[])?;
        self.lex.next()?;
        Ok(id)
    }

    /// `+a` or `-a`, which of a number alone is another number.
    fn signed(&mut self, negative: bool, a: Id) -> Result<Id> {
        let Node { op, next } = self.path.nodes[a.0 as usize];
        match (op, next) {
            (Op::Number(..), None) if !negative => Ok(a),
            (Op::Number(tag, Span(from, to)), None) => {
                let mut text = vec![b'-'];
                number::Number::unpack(tag, &self.path.bytes[from as usize..to as usize])
                    .print(&mut text);
                let text = text.strip_prefix(b"--").unwrap_or(&text);
                let from = self.path.bytes.len() as u32;
                let tag = number::read(text, &mut self.path.bytes)?;
                let span = Span(from, self.path.bytes.len() as u32);
                // Its sign is read again as one.
                self.add_around(Op::Number(tag, span), 1)
            }
            _ => {
                let op = if negative { Op::Minus(a) } else { Op::Plus(a) };
                // What it signs is printed in parentheses, unless it is a
                // value, and has to be read again.
                let around = u32::from(priority(self.path.nodes[a.0 as usize].op) <= priority(op));
                self.add_around(op, self.depth(a) + around)
            }
        }
    }

    /// Reads what is in a bracket, which was the word before.
    fn within<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        self.open += 1;
        if self.open > MAX_DEPTH {
            return Err(too_deep());
        }
        let read = f(self)?;
        self.open -= 1;
        Ok(read)
    }

    /// `expr_or_predicate`
    fn either(&mut self) -> Result<Read> {
        let mut left = self.all()?;
        while let Read::Predicate(a) = left
            && self.eat(Tok::Or)?
        {
            let b = self.all()?;
            let b = self.held(b)?;
            left = Read::Predicate(self.add(Op::Or(a, b), &[a, b])?);
        }
        Ok(left)
    }

    /// Predicates between `&&`, or an expression.
    fn all(&mut self) -> Result<Read> {
        let mut left = self.one()?;
        while let Read::Predicate(a) = left
            && self.eat(Tok::And)?
        {
            let b = self.one()?;
            let b = self.held(b)?;
            left = Read::Predicate(self.add(Op::And(a, b), &[a, b])?);
        }
        Ok(left)
    }

    /// A predicate, where nothing else may stand.
    fn held(&self, read: Read) -> Result<Id> {
        match read {
            Read::Predicate(p) => Ok(p),
            Read::Value(_) => Err(self.unexpected()),
        }
    }

    fn predicate(&mut self) -> Result<Id> {
        let read = self.either()?;
        self.held(read)
    }

    /// A predicate without `&&` or `||`, or an expression.
    fn one(&mut self) -> Result<Read> {
        let first = match self.lex.tok {
            Tok::Not => {
                self.lex.next()?;
                let a = match self.lex.tok {
                    Tok::Char(b'(') => {
                        self.lex.next()?;
                        let a = self.within(Self::predicate)?;
                        self.expect(Tok::Char(b')'))?;
                        a
                    }
                    Tok::Word(Word::Exists) => self.exists()?,
                    _ => return Err(self.unexpected()),
                };
                return self.add(Op::Not(a), &[a]).map(Read::Predicate);
            }
            Tok::Word(Word::Exists) => return self.exists().map(Read::Predicate),
            Tok::Char(b'(') => match self.bracketed()? {
                Read::Value(first) => first,
                Read::Predicate(a) if self.eat(Tok::Word(Word::Is))? => {
                    self.expect(Tok::Word(Word::Unknown))?;
                    return self.add(Op::IsUnknown(a), &[a]).map(Read::Predicate);
                }
                read => return Ok(read),
            },
            _ => self.unary()?,
        };
        let a = self.sum(first)?;
        let op = match self.lex.tok {
            Tok::Equal => BinaryOp::Eq,
            Tok::NotEqual => BinaryOp::Ne,
            Tok::Less => BinaryOp::Lt,
            Tok::Greater => BinaryOp::Gt,
            Tok::LessEqual => BinaryOp::Le,
            Tok::GreaterEqual => BinaryOp::Ge,
            Tok::Word(Word::Starts) => {
                self.lex.next()?;
                self.expect(Tok::Word(Word::With))?;
                let b = match self.lex.tok {
                    Tok::String => self.named(Op::String)?,
                    Tok::Variable => self.named(Op::Variable)?,
                    _ => return Err(self.unexpected()),
                };
                return self.add(Op::StartsWith(a, b), &[a, b]).map(Read::Predicate);
            }
            Tok::Word(Word::LikeRegex) => return self.like_regex(a).map(Read::Predicate),
            _ => return Ok(Read::Value(a)),
        };
        self.lex.next()?;
        let b = self.expr()?;
        self.add(Op::Compare(op, a, b), &[a, b])
            .map(Read::Predicate)
    }

    /// `exists (expr)`
    fn exists(&mut self) -> Result<Id> {
        self.lex.next()?;
        self.expect(Tok::Char(b'('))?;
        let a = self.within(Self::expr)?;
        self.expect(Tok::Char(b')'))?;
        self.add(Op::Exists(a), &[a])
    }

    /// What is behind `like_regex`.
    fn like_regex(&mut self, a: Id) -> Result<Id> {
        self.lex.next()?;
        if self.lex.tok != Tok::String {
            return Err(self.unexpected());
        }
        let pattern = self.span();
        self.lex.next()?;
        let mut flags = 0;
        let flagged = self.eat(Tok::Word(Word::Flag))?;
        if flagged {
            if self.lex.tok != Tok::String {
                return Err(self.unexpected());
            }
            flags = super::regex_flags(&self.lex.value)?;
        }
        if self.check {
            let pattern = &self.path.bytes[pattern.0 as usize..pattern.1 as usize];
            super::check_regex(pattern, flags, self.budget)?;
        }
        if flagged {
            self.lex.next()?;
        }
        self.add(Op::LikeRegex(a, pattern, flags), &[a])
    }

    fn expr(&mut self) -> Result<Id> {
        let first = self.unary()?;
        self.sum(first)
    }

    /// What `first` and the `+` and `-` behind it make.
    fn sum(&mut self, first: Id) -> Result<Id> {
        let mut a = self.product(first)?;
        loop {
            let op = match self.lex.tok {
                Tok::Char(b'+') => BinaryOp::Add,
                Tok::Char(b'-') => BinaryOp::Sub,
                _ => return Ok(a),
            };
            self.lex.next()?;
            let b = self.unary()?;
            let b = self.product(b)?;
            a = self.add(Op::Arith(op, a, b), &[a, b])?;
        }
    }

    /// What `a` and the `*`, `/` and `%` behind it make.
    fn product(&mut self, mut a: Id) -> Result<Id> {
        loop {
            let op = match self.lex.tok {
                Tok::Char(b'*') => BinaryOp::Mul,
                Tok::Char(b'/') => BinaryOp::Div,
                Tok::Char(b'%') => BinaryOp::Mod,
                _ => return Ok(a),
            };
            self.lex.next()?;
            let b = self.unary()?;
            a = self.add(Op::Arith(op, a, b), &[a, b])?;
        }
    }

    /// A value with its accessors, behind any signs.
    fn unary(&mut self) -> Result<Id> {
        let negative = match self.lex.tok {
            Tok::Char(b'+') => false,
            Tok::Char(b'-') => true,
            Tok::Char(b'(') => {
                return match self.bracketed()? {
                    Read::Value(a) => Ok(a),
                    Read::Predicate(_) => Err(self.unexpected()),
                };
            }
            _ => {
                let a = self.primary()?;
                return self.accessors(a);
            }
        };
        self.lex.next()?;
        let a = self.within(Self::unary)?;
        self.signed(negative, a)
    }

    /// What is in parentheses: of a predicate with an accessor the value.
    fn bracketed(&mut self) -> Result<Read> {
        self.lex.next()?;
        let read = self.within(Self::either)?;
        self.expect(Tok::Char(b')'))?;
        match read {
            Read::Value(a) => self.accessors(a).map(Read::Value),
            Read::Predicate(a) if self.at_accessor() => self.accessors(a).map(Read::Value),
            read => Ok(read),
        }
    }

    fn primary(&mut self) -> Result<Id> {
        let op = match self.lex.tok {
            Tok::String => return self.named(Op::String),
            Tok::Variable => return self.named(Op::Variable),
            Tok::Int | Tok::Numeric => return self.number(),
            Tok::Char(b'$') => Op::Root,
            Tok::Char(b'@') => Op::Current,
            Tok::Word(Word::Last) => Op::Last,
            Tok::Word(Word::Null) => Op::Null,
            Tok::Word(Word::True) => Op::Bool(true),
            Tok::Word(Word::False) => Op::Bool(false),
            _ => return Err(self.unexpected()),
        };
        let id = self.add(op, &[])?;
        self.lex.next()?;
        Ok(id)
    }
}
