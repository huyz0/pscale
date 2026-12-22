//! The functions of `pg_proc` that take or give arrays of any type.

use std::fmt;

use super::call::{Arg, Cx, Sink};
use super::{change, find, json, text};
use crate::error::Result;
use crate::types::TypeKind;

/// What an argument or a result is declared as.
#[derive(Clone, Copy, PartialEq)]
enum Of {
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
}

type Body = fn(&Cx<'_>, &[Arg<'_>], &mut Sink<'_, '_>) -> Result<bool>;

struct Entry {
    oid: u32,
    name: &'static str,
    args: &'static [Of],
    ret: Of,
    /// Whether it is never called with a null, which makes it null.
    strict: bool,
    volatility: Volatility,
    body: Body,
}

#[derive(Clone, Copy, PartialEq)]
enum Volatility {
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

const INT: Of = Of::Is(TypeKind::Int4);
const TEXT: Of = Of::Is(TypeKind::Text);
const BOOL: Of = Of::Is(TypeKind::Bool);
const JSON: Of = Of::Is(TypeKind::Json);
const JSONB: Of = Of::Is(TypeKind::Jsonb);

const fn strict(oid: u32, name: &'static str, args: &'static [Of], ret: Of, body: Body) -> Entry {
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
const fn nulls(oid: u32, name: &'static str, args: &'static [Of], ret: Of, body: Body) -> Entry {
    Entry {
        strict: false,
        ..strict(oid, name, args, ret, body)
    }
}

const fn volatile(e: Entry) -> Entry {
    Entry {
        volatility: Volatility::Volatile,
        ..e
    }
}

/// It prints elements, as the session's settings say.
const fn stable(e: Entry) -> Entry {
    Entry {
        volatility: Volatility::Stable,
        ..e
    }
}

use Of::{Array, Element};

static TABLE: &[Entry] = &[
    nulls(
        376,
        "string_to_array",
        &[TEXT, TEXT, TEXT],
        Of::Texts,
        text::split,
    ),
    nulls(
        378,
        "array_append",
        &[Array, Element],
        Array,
        |_, args, out| change::add(false, args, out),
    ),
    nulls(
        379,
        "array_prepend",
        &[Element, Array],
        Array,
        |_, args, out| change::add(true, args, out),
    ),
    strict(382, "btarraycmp", &[Array, Array], INT, find::compare),
    nulls(383, "array_cat", &[Array, Array], Array, change::concat),
    stable(nulls(
        384,
        "array_to_string",
        &[Array, TEXT, TEXT],
        TEXT,
        text::join,
    )),
    nulls(
        394,
        "string_to_array",
        &[TEXT, TEXT],
        Of::Texts,
        text::split,
    ),
    stable(strict(
        395,
        "array_to_string",
        &[Array, TEXT],
        TEXT,
        text::join,
    )),
    strict(
        515,
        "array_larger",
        &[Array, Array],
        Array,
        |_, args, out| find::pick(true, args, out),
    ),
    strict(
        516,
        "array_smaller",
        &[Array, Array],
        Array,
        |_, args, out| find::pick(false, args, out),
    ),
    strict(747, "array_dims", &[Array], TEXT, find::dims),
    strict(748, "array_ndims", &[Array], INT, find::ndims),
    nulls(
        1193,
        "array_fill",
        &[Element, Of::Ints],
        Array,
        change::fill,
    ),
    nulls(
        1286,
        "array_fill",
        &[Element, Of::Ints, Of::Ints],
        Array,
        change::fill,
    ),
    strict(2091, "array_lower", &[Array, INT], INT, find::lower),
    strict(2092, "array_upper", &[Array, INT], INT, find::upper),
    strict(2176, "array_length", &[Array, INT], INT, find::length),
    strict(2747, "arrayoverlap", &[Array, Array], BOOL, find::overlap),
    strict(2748, "arraycontains", &[Array, Array], BOOL, find::contains),
    strict(
        2749,
        "arraycontained",
        &[Array, Array],
        BOOL,
        find::contained,
    ),
    strict(
        2767,
        "regexp_split_to_array",
        &[TEXT, TEXT],
        Of::Texts,
        text::split_matches,
    ),
    strict(
        2768,
        "regexp_split_to_array",
        &[TEXT, TEXT, TEXT],
        Of::Texts,
        text::split_matches,
    ),
    nulls(
        3167,
        "array_remove",
        &[Array, Element],
        Array,
        change::remove,
    ),
    nulls(
        3168,
        "array_replace",
        &[Array, Element, Element],
        Array,
        change::replace,
    ),
    strict(3179, "cardinality", &[Array], INT, find::cardinality),
    strict(3202, "json_object", &[Of::Texts], JSON, json::json_object),
    strict(
        3203,
        "json_object",
        &[Of::Texts, Of::Texts],
        JSON,
        json::json_object,
    ),
    strict(
        3217,
        "jsonb_extract_path",
        &[JSONB, Of::Texts],
        JSONB,
        json::jsonb_path,
    ),
    strict(3218, "width_bucket", &[Element, Array], INT, find::bucket),
    strict(
        3263,
        "jsonb_object",
        &[Of::Texts],
        JSONB,
        json::jsonb_object,
    ),
    strict(
        3264,
        "jsonb_object",
        &[Of::Texts, Of::Texts],
        JSONB,
        json::jsonb_object,
    ),
    nulls(
        3277,
        "array_position",
        &[Array, Element],
        INT,
        find::position,
    ),
    nulls(
        3278,
        "array_position",
        &[Array, Element, INT],
        INT,
        find::position,
    ),
    nulls(
        3279,
        "array_positions",
        &[Array, Element],
        Of::Ints,
        find::positions,
    ),
    strict(
        3304,
        "jsonb_delete_path",
        &[JSONB, Of::Texts],
        JSONB,
        json::delete_path,
    ),
    strict(
        3305,
        "jsonb_set",
        &[JSONB, Of::Texts, JSONB, BOOL],
        JSONB,
        json::set,
    ),
    strict(
        3343,
        "jsonb_delete",
        &[JSONB, Of::Texts],
        JSONB,
        json::delete,
    ),
    strict(
        3579,
        "jsonb_insert",
        &[JSONB, Of::Texts, JSONB, BOOL],
        JSONB,
        json::insert,
    ),
    strict(
        3940,
        "jsonb_extract_path_text",
        &[JSONB, Of::Texts],
        TEXT,
        json::jsonb_path_text,
    ),
    strict(
        3951,
        "json_extract_path",
        &[JSON, Of::Texts],
        JSON,
        json::json_path,
    ),
    strict(
        3953,
        "json_extract_path_text",
        &[JSON, Of::Texts],
        TEXT,
        json::json_path_text,
    ),
    strict(
        4048,
        "jsonb_exists_any",
        &[JSONB, Of::Texts],
        BOOL,
        json::exists_any,
    ),
    strict(
        4049,
        "jsonb_exists_all",
        &[JSONB, Of::Texts],
        BOOL,
        json::exists_all,
    ),
    nulls(
        5054,
        "jsonb_set_lax",
        &[JSONB, Of::Texts, JSONB, BOOL, TEXT],
        JSONB,
        json::set_lax,
    ),
    strict(
        3396,
        "regexp_match",
        &[TEXT, TEXT],
        Of::Texts,
        text::first_match,
    ),
    strict(
        3397,
        "regexp_match",
        &[TEXT, TEXT, TEXT],
        Of::Texts,
        text::first_match,
    ),
    strict(6172, "trim_array", &[Array, INT], Array, change::trim),
    volatile(strict(
        6215,
        "array_shuffle",
        &[Array],
        Array,
        change::shuffle,
    )),
    volatile(strict(
        6216,
        "array_sample",
        &[Array, INT],
        Array,
        change::sample,
    )),
];

/// What functions of any number of values of any types do with an array of
/// them (`VARIADIC a`).
static VARIADIC: &[Entry] = &[
    strict(438, "num_nulls", &[Array], INT, |_, args, out| {
        text::count(args[0], true, out)
    }),
    strict(440, "num_nonnulls", &[Array], INT, |_, args, out| {
        text::count(args[0], false, out)
    }),
    stable(strict(3058, "concat", &[Array], TEXT, |cx, args, out| {
        text::join(cx, &[args[0], Some(b"")], out)
    })),
    stable(strict(
        3059,
        "concat_ws",
        &[TEXT, Array],
        TEXT,
        |cx, args, out| text::join(cx, &[args[1], args[0]], out),
    )),
    stable(nulls(3539, "format", &[TEXT, Array], TEXT, text::format)),
];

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
        }
    }
}
