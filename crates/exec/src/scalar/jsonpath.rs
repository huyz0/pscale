//! `jsonpath`: read, checked and printed. A value is its text, which is read
//! into a [`Path`] where it is used: once for most batches.

mod keep;
mod lex;
mod parse;
mod print;
pub(crate) mod run;
#[cfg(test)]
mod tests;

use pscale_regex::{Flags, Regex};

use crate::error::{ExecError, Result, SqlState};
use crate::eval::room::Room;
use crate::expr::BinaryOp;
use crate::func::kernel::{LONGEST, Out, one};
use crate::memory::{MemoryBudget, Reservation};
use crate::scalar::patterns::READING;
use crate::types::jsonb::Tag;
use crate::types::{Datum, TypeKind};

/// How deep the parts of a path nest, so that reading, printing and
/// evaluating one fit in the stack a server's threads have. Postgres's own
/// limits are near 5,000 brackets.
const MAX_DEPTH: u32 = 3_000;

/// A part of a path, by its place.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Id(u32);

/// A string among a path's bytes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Span(u32, u32);

/// A part of a path, and the accessor behind it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Node {
    pub(crate) op: Op,
    pub(crate) next: Option<Id>,
}

/// What a part of a path is (`JsonPathItemType`).
#[derive(Clone, Copy, Debug)]
pub(crate) enum Op {
    Null,
    Bool(bool),
    String(Span),
    /// A number as `jsonb` holds it.
    Number(Tag, Span),
    Variable(Span),
    /// `$`
    Root,
    /// `@`
    Current,
    Last,
    And(Id, Id),
    Or(Id, Id),
    Not(Id),
    IsUnknown(Id),
    Exists(Id),
    /// `==` and its kin.
    Compare(BinaryOp, Id, Id),
    StartsWith(Id, Id),
    LikeRegex(Id, Span, u8),
    /// `+` and its kin.
    Arith(BinaryOp, Id, Id),
    Plus(Id),
    Minus(Id),
    /// `[*]`
    AnyArray,
    /// `.*`
    AnyKey,
    /// `**` from one level to another; [`Op::DEEPEST`] is `last`.
    Any(u32, u32),
    Key(Span),
    /// `[a, b to c]`: which of [`Path::ranges`].
    Index(u32, u32),
    /// `?(..)`
    Filter(Id),
    Method(Method),
    /// `.decimal(p, s)`
    Decimal(Option<Id>, Option<Id>),
    /// `.datetime(template)`, and those with a precision.
    Time(TimeMethod, Option<Id>),
}

impl Op {
    /// The level of the values that have none in them.
    pub(crate) const DEEPEST: u32 = u32::MAX;

    /// Whether it is true, false or unknown.
    #[inline]
    pub(crate) fn is_predicate(self) -> bool {
        matches!(
            self,
            Op::And(..)
                | Op::Or(..)
                | Op::Not(_)
                | Op::IsUnknown(_)
                | Op::Exists(_)
                | Op::Compare(..)
                | Op::StartsWith(..)
                | Op::LikeRegex(..)
        )
    }
}

/// A method without arguments.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Method {
    Type,
    Size,
    Abs,
    Floor,
    Ceiling,
    Double,
    KeyValue,
    Bigint,
    Boolean,
    Date,
    Integer,
    Number,
    String,
}

impl Method {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Method::Type => "type",
            Method::Size => "size",
            Method::Abs => "abs",
            Method::Floor => "floor",
            Method::Ceiling => "ceiling",
            Method::Double => "double",
            Method::KeyValue => "keyvalue",
            Method::Bigint => "bigint",
            Method::Boolean => "boolean",
            Method::Date => "date",
            Method::Integer => "integer",
            Method::Number => "number",
            Method::String => "string",
        }
    }
}

/// A method that makes a time of a string and may have an argument.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TimeMethod {
    Datetime,
    Time,
    TimeTz,
    Timestamp,
    TimestampTz,
}

impl TimeMethod {
    pub(crate) fn name(self) -> &'static str {
        match self {
            TimeMethod::Datetime => "datetime",
            TimeMethod::Time => "time",
            TimeMethod::TimeTz => "time_tz",
            TimeMethod::Timestamp => "timestamp",
            TimeMethod::TimestampTz => "timestamp_tz",
        }
    }
}

/// How an operator is written (`jspOperationName`).
pub(crate) fn symbol(op: BinaryOp) -> &'static str {
    match op {
        BinaryOp::Eq => "==",
        BinaryOp::Ne => "!=",
        BinaryOp::Lt => "<",
        BinaryOp::Gt => ">",
        BinaryOp::Le => "<=",
        BinaryOp::Ge => ">=",
        BinaryOp::Add => "+",
        BinaryOp::Sub => "-",
        BinaryOp::Mul => "*",
        BinaryOp::Div => "/",
        _ => "%",
    }
}

/// A path that has been read, and room to read the next.
#[derive(Debug, Default)]
pub(crate) struct Path {
    pub(crate) lax: bool,
    pub(crate) first: Id,
    nodes: Vec<Node>,
    /// How deep each part nests.
    depths: Vec<u32>,
    /// The strings and numbers in it.
    bytes: Vec<u8>,
    /// The subscripts of its [`Op::Index`]es.
    ranges: Vec<(Id, Option<Id>)>,
    /// Those of the ones that are not read to their ends.
    open: Vec<(Id, Option<Id>)>,
    /// The value of the word read last.
    value: Vec<u8>,
    held: Option<Reservation>,
}

impl Path {
    /// Whether it has a `.time_tz()`, which makes one of a `timestamptz` by
    /// the session's zone in every function.
    pub(crate) fn reads_zone(&self) -> bool {
        let reads = |n: &Node| matches!(n.op, Op::Time(TimeMethod::TimeTz, _));
        self.nodes.iter().any(reads)
    }

    #[inline]
    pub(crate) fn node(&self, id: Id) -> Node {
        self.nodes[id.0 as usize]
    }

    #[inline]
    pub(crate) fn bytes(&self, s: Span) -> &[u8] {
        &self.bytes[s.0 as usize..s.1 as usize]
    }

    #[inline]
    pub(crate) fn ranges(&self, from: u32, to: u32) -> &[(Id, Option<Id>)] {
        &self.ranges[from as usize..to as usize]
    }
}

/// The flags of `like_regex`, each the bit of its place.
const REGEX_FLAGS: &[u8; 5] = b"ismxq";

/// The flags a string names, or an error at the first that is none.
fn regex_flags(names: &[u8]) -> Result<u8> {
    let mut flags = 0;
    for (i, name) in names.iter().enumerate() {
        match REGEX_FLAGS.iter().position(|f| f == name) {
            Some(bit) => flags |= 1 << bit,
            None => {
                let rest = String::from_utf8_lossy(&names[i..]);
                let name = rest.chars().next().unwrap_or_default();
                return Err(lex::invalid(
                    SqlState::SyntaxError,
                    format!("Unrecognized flag character \"{name}\" in LIKE_REGEX predicate."),
                ));
            }
        }
    }
    Ok(flags)
}

/// What the flags of a `like_regex` say to the matcher
/// (`jspConvertRegexFlags`).
pub(crate) fn matcher_flags(flags: u8) -> Result<Flags> {
    let has = |name| {
        let bit = REGEX_FLAGS.iter().position(|f| *f == name);
        bit.is_some_and(|bit| flags & 1 << bit != 0)
    };
    let mut to = Flags::ADVANCED;
    if has(b'q') {
        // The others mean nothing with it.
        to = Flags::QUOTE;
    } else {
        if !has(b's') {
            to.set(Flags::NLSTOP);
        }
        if has(b'm') {
            to.set(Flags::NLANCH);
        }
        if has(b'x') {
            return Err(ExecError::new(
                SqlState::FeatureNotSupported,
                "XQuery \"x\" flag (expanded regular expressions) is not implemented",
            ));
        }
    }
    if has(b'i') {
        to.set(Flags::ICASE);
    }
    Ok(to)
}

/// Refuses a pattern that is no regular expression.
fn check_regex(pattern: &[u8], flags: u8, budget: Option<&MemoryBudget>) -> Result<()> {
    let _held = Room::new(budget).beside(pattern.len().saturating_mul(READING))?;
    let flags = matcher_flags(flags)?;
    let pattern = String::from_utf8_lossy(pattern);
    match Regex::new(&pattern, flags, &|| false) {
        Ok(_) => Ok(()),
        Err(e) => Err(ExecError::new(
            SqlState::InvalidRegularExpression,
            format!("invalid regular expression: {e}"),
        )),
    }
}

/// `54001`
#[cold]
fn too_deep() -> ExecError {
    crate::scalar::json::too_deep()
}

/// `jsonpath_in`.
pub fn jsonpath_in(text: &str, budget: Option<&MemoryBudget>) -> Result<Datum> {
    one(TypeKind::JsonPath, budget, |out| {
        Path::default().accept(text.as_bytes(), out)
    })
}

/// `jsonpath_out` of a value, which `path` is there to read.
pub(crate) fn print(kept: &[u8], path: &mut Path, out: &mut Out<'_>) -> Result<()> {
    if !kept.starts_with(b" ") {
        return out.put(kept);
    }
    path.read(kept, out.budget())?;
    print::print(path, out)
}

/// The same, appended to `to`. What a value prints as may be much longer
/// than it, as `1e1000` is, so it is counted while it is written.
pub(crate) fn jsonpath_out(
    kept: &[u8],
    budget: Option<&MemoryBudget>,
    to: &mut String,
) -> Result<()> {
    let mut out = Out::new(budget);
    print(kept, &mut Path::default(), &mut out)?;
    to.push_str(&String::from_utf8_lossy(out.written()));
    Ok(())
}

/// Appends the beginning of a path as text, or all of it, if that is no
/// more than about `most` bytes.
pub fn output(text: &str, most: usize, to: &mut String) {
    let mut out = Out::new(None).at_most(most.min(LONGEST));
    // What does not fit is left out, as said.
    let _ = print(text.as_bytes(), &mut Path::default(), &mut out);
    to.push_str(&String::from_utf8_lossy(out.written()));
}
