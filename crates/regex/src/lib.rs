//! Regular expressions as Postgres 17 has them: advanced, extended and
//! basic expressions with its escapes and options, look-around and back
//! references, and its choice among the matches there are.
//!
//! The syntax and the matching rules are ported from Postgres's
//! `src/backend/regex`, which is Henry Spencer's package (its notice is in
//! `NOTICE`). The automata are not: they are built from the characters a
//! text holds as they are met, share the instructions of one program, and
//! are kept from one text to the next.

mod chars;
mod dfa;
mod find;
mod lang;
mod lex;
mod nfa;
/// The same tests while few states are kept.
#[cfg(test)]
#[path = "../tests/oracle.rs"]
mod oracle;
mod parse;
#[cfg(test)]
mod tests;

#[cfg(test)]
extern crate self as pscale_regex;

use std::fmt;
use std::ops::BitOr;

pub use find::{Regex, Search, Span};

/// Why a pattern is refused, or a search is given up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// `***?`
    Pattern,
    /// `[.nothing.]`
    Collating,
    /// `[:nothing:]`
    Class,
    /// A backslash before what it means nothing with.
    Escape,
    /// `\1` without a group.
    Backref,
    /// `[` without its end.
    Bracket,
    /// `(` or `)` alone.
    Paren,
    /// `{` without its end.
    Brace,
    /// A bound that is no count.
    Count,
    /// `[b-a]`
    Range,
    /// A quantifier of nothing.
    Repeat,
    /// Options that exclude each other.
    Argument,
    /// `(?j)`
    Option,
    /// More states, or groups within groups, than a pattern may have.
    TooBig,
    /// More kinds of characters than a pattern may tell apart.
    Colors,
    /// The caller asked to stop.
    Stopped,
}

impl fmt::Display for Error {
    /// As Postgres words it.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Error::Pattern => "invalid regexp (reg version 0.8)",
            Error::Collating => "invalid collating element",
            Error::Class => "invalid character class",
            Error::Escape => "invalid escape \\ sequence",
            Error::Backref => "invalid backreference number",
            Error::Bracket => "brackets [] not balanced",
            Error::Paren => "parentheses () not balanced",
            Error::Brace => "braces {} not balanced",
            Error::Count => "invalid repetition count(s)",
            Error::Range => "invalid character range",
            Error::Repeat => "quantifier operand invalid",
            Error::Argument => "invalid argument to regex function",
            Error::Option => "invalid embedded option",
            Error::TooBig => "regular expression is too complex",
            Error::Colors => "too many colors",
            Error::Stopped => "stopped",
        })
    }
}

impl std::error::Error for Error {}

/// How a pattern is read and matched.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Flags(u16);

impl Flags {
    /// A basic expression.
    pub const BASIC: Flags = Flags(0);
    /// An extended expression.
    pub const EXTENDED: Flags = Flags(1);
    /// Escapes, look-around and reluctant quantifiers in one.
    pub const ADVF: Flags = Flags(2);
    /// Both: what patterns are unless they say otherwise.
    pub const ADVANCED: Flags = Flags(3);
    /// A literal string.
    pub const QUOTE: Flags = Flags(4);
    /// The case of ASCII letters does not matter.
    pub const ICASE: Flags = Flags(8);
    /// Nobody asks what the groups matched.
    pub const NOSUB: Flags = Flags(16);
    /// Space and comments are ignored.
    pub const EXPANDED: Flags = Flags(32);
    /// Neither `.` nor `[^` matches a newline.
    pub const NLSTOP: Flags = Flags(64);
    /// `^` and `$` match beside a newline.
    pub const NLANCH: Flags = Flags(128);
    /// Both of these.
    pub const NEWLINE: Flags = Flags(192);

    /// Whether it has all of `f`.
    pub fn has(self, f: Flags) -> bool {
        self.0 & f.0 == f.0
    }

    /// Whether it has any of `f`.
    fn any(self, f: Flags) -> bool {
        self.0 & f.0 != 0
    }

    /// Adds `f`.
    pub fn set(&mut self, f: Flags) {
        self.0 |= f.0;
    }

    /// Takes `f` away.
    pub fn clear(&mut self, f: Flags) {
        self.0 &= !f.0;
    }
}

impl BitOr for Flags {
    type Output = Flags;
    fn bitor(self, other: Flags) -> Flags {
        Flags(self.0 | other.0)
    }
}
