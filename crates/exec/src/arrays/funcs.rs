//! The functions of `pg_proc` that take or give arrays of any type.

use std::fmt;

use super::call::{Arg, Cx, Sink};
use super::table::{TABLE, VARIADIC};
use super::text;
use crate::error::Result;
use crate::types::TypeKind;

/// What an argument or a result is declared as.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Of {
    /// `anyarray`: an array of the call's element type.
    Array,
    /// `anyelement`: that type.
    Element,
    /// A type of its own.
    Is(TypeKind),
    /// `integer[]`.
    Ints,
    /// `text[]`.
    Texts,
    /// Any number of values, each of any type.
    Values,
}

pub(super) type Body = fn(&Cx<'_>, &[Arg<'_>], &mut Sink<'_, '_>) -> Result<bool>;

pub(super) struct Entry {
    pub(super) oid: u32,
    pub(super) name: &'static str,
    pub(super) args: &'static [Of],
    pub(super) ret: Of,
    /// Whether it is never called with a null, which makes it null.
    pub(super) strict: bool,
    pub(super) volatility: Volatility,
    pub(super) body: Body,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Volatility {
    Immutable,
    Stable,
    Volatile,
}

/// A function on arrays.
#[derive(Clone, Copy)]
pub struct ArrayFunc(&'static Entry);

impl PartialEq for ArrayFunc {
    fn eq(&self, other: &ArrayFunc) -> bool {
        self.0.oid == other.0.oid
    }
}

impl fmt::Debug for ArrayFunc {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}#{}", self.0.name, self.0.oid)
    }
}

pub(super) const INT: Of = Of::Is(TypeKind::Int4);
pub(super) const TEXT: Of = Of::Is(TypeKind::Text);
pub(super) const BOOL: Of = Of::Is(TypeKind::Bool);
pub(super) const JSON: Of = Of::Is(TypeKind::Json);
pub(super) const JSONB: Of = Of::Is(TypeKind::Jsonb);
pub(super) const RECORD: Of = Of::Is(TypeKind::Record);

pub(super) const fn strict(
    oid: u32,
    name: &'static str,
    args: &'static [Of],
    ret: Of,
    body: Body,
) -> Entry {
    Entry {
        oid,
        name,
        args,
        ret,
        strict: true,
        volatility: Volatility::Immutable,
        body,
    }
}

/// A function that sees nulls.
pub(super) const fn nulls(
    oid: u32,
    name: &'static str,
    args: &'static [Of],
    ret: Of,
    body: Body,
) -> Entry {
    Entry {
        strict: false,
        ..strict(oid, name, args, ret, body)
    }
}

pub(super) const fn volatile(e: Entry) -> Entry {
    Entry {
        volatility: Volatility::Volatile,
        ..e
    }
}

/// It prints elements, as the session's settings say.
pub(super) const fn stable(e: Entry) -> Entry {
    Entry {
        volatility: Volatility::Stable,
        ..e
    }
}

impl ArrayFunc {
    /// The function with this `pg_proc` OID, if the executor has it.
    pub fn by_oid(oid: u32) -> Option<ArrayFunc> {
        TABLE.iter().find(|e| e.oid == oid).map(ArrayFunc)
    }

    /// The same for a call with `VARIADIC` of a function that takes values
    /// of any types.
    pub fn variadic(oid: u32) -> Option<ArrayFunc> {
        VARIADIC.iter().find(|e| e.oid == oid).map(ArrayFunc)
    }

    /// Whether its last argument is `VARIADIC`.
    pub fn is_variadic(self) -> bool {
        ArrayFunc::variadic(self.0.oid).is_some()
    }

    /// Every function.
    pub fn all() -> impl Iterator<Item = ArrayFunc> {
        TABLE.iter().chain(VARIADIC).map(ArrayFunc)
    }

    /// Its `pg_proc` OID.
    pub fn oid(self) -> u32 {
        self.0.oid
    }

    /// Its SQL name.
    pub fn name(self) -> &'static str {
        self.0.name
    }

    /// The kinds of its arguments in a call on elements of kind `element`.
    pub fn args(self, element: TypeKind) -> Option<Vec<TypeKind>> {
        self.0.args.iter().map(|a| a.kind(Some(element))).collect()
    }

    /// Its result's kind on arguments of these, `None` if it takes no such.
    pub(super) fn ret(self, args: &[TypeKind]) -> Option<TypeKind> {
        if let [Of::Values] = self.0.args {
            return self.0.ret.kind(None);
        }
        if args.len() != self.0.args.len() {
            return None;
        }
        let known = self.0.args.iter().zip(args).find_map(|(of, k)| match of {
            Of::Array => k.element(),
            Of::Element => Some(*k),
            _ => None,
        });
        let mut each = self.0.args.iter().zip(args);
        let takes = each.all(|(of, k)| of.kind(known) == Some(*k));
        takes.then(|| self.0.ret.kind(known)).flatten()
    }

    /// Whether a null argument makes its result null.
    pub fn is_strict(self) -> bool {
        self.0.strict
    }

    /// Whether its result depends on the session or the moment.
    pub fn is_stable(self) -> bool {
        self.0.volatility != Volatility::Immutable
    }

    /// Whether two calls on the same arguments may differ.
    pub fn is_volatile(self) -> bool {
        self.0.volatility == Volatility::Volatile
    }

    pub(super) fn run(self, cx: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
        (self.0.body)(cx, args, out)
    }
}

impl Of {
    fn kind(self, element: Option<TypeKind>) -> Option<TypeKind> {
        match self {
            Of::Array => element?.array(),
            Of::Element => element,
            Of::Is(k) => Some(k),
            Of::Ints => TypeKind::Int4.array(),
            Of::Texts => text::TEXTS,
            Of::Values => None,
        }
    }
}
