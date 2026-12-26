//! The built-in functions, by their `pg_proc` OID (OQ-66). An entry has a
//! batch kernel and a call on one row, both from one body, so that they
//! cannot differ. A function without an entry is refused when a query is
//! planned.

mod acl;
mod any;
mod bits;
mod bytea;
mod cell;
pub(crate) mod concat;
mod dates;
mod draws;
mod encoding;
mod encodings;
mod erf;
mod escapes;
mod float;
mod format;
mod hash;
mod host;
mod int;
mod json;
pub(crate) mod jsonpath;
pub(crate) mod kernel;
mod md5;
mod money;
mod name;
mod net;
pub(crate) mod numeric;
mod objects;
pub(crate) mod out;
mod overlaps;
mod parts;
pub(crate) mod regex;
mod rights;
mod schema;
pub(crate) mod search;
mod sequence;
mod share;
mod sizes;
mod statistics;
mod storage;
mod string;
#[cfg(test)]
mod tests;
mod unicode;
mod unistr;
mod vector;
mod zoned;

pub(crate) use any::format_array;
pub use any::quote_ident;
pub use encodings::encoding_number;
pub use share::PARTITION_OF;
pub(crate) use share::satisfies;

use std::fmt;

use crate::batch::Sel;
use crate::error::Result;
use crate::eval::Val;
use crate::scalar::eval::Env;
use crate::types::{Datum, SqlType, TypeKind};

/// The function over the selected rows of a batch of so many rows.
type Batch = for<'b> fn(&[Val<'b>], usize, Sel<'_>, &Env<'_>) -> Result<Val<'static>>;
/// The function over one row.
type Row = fn(&[Datum], &Env<'_>) -> Result<Datum>;

/// How a function runs.
#[derive(Clone, Copy)]
enum Run {
    /// Null if an argument is, and never called with one.
    Strict(Batch, Row),
    /// As `Strict`, but null on some values too.
    Partial(Batch, Row),
    /// As `Strict`, but each call may give another value, even on the same
    /// arguments.
    Each(Batch, Row),
    /// As `Partial`, row by row.
    Row(Row),
    /// As `Row`, but sees nulls.
    Nulls(Row),
    /// As `Each`, row by row, but sees nulls.
    EachNulls(Row),
    /// Sees nulls, and takes any number of arguments of any type after
    /// those declared.
    Any(cell::AnyText),
    /// Counts the arguments, of any type, that are null, or that are not.
    Count(bool),
    /// Looks for the partition of rows by any number of values.
    Share(share::Of),
}

/// A function of `pg_proc`.
struct Entry {
    oid: u32,
    name: &'static str,
    args: &'static [TypeKind],
    ret: TypeKind,
    /// Whether its result depends on the session or the moment.
    stable: bool,
    run: Run,
}

/// A function the executor runs.
#[derive(Clone, Copy)]
pub struct Func(&'static Entry);

impl PartialEq for Func {
    fn eq(&self, other: &Func) -> bool {
        self.0.oid == other.0.oid
    }
}

impl Eq for Func {}

impl std::hash::Hash for Func {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.oid.hash(state);
    }
}

impl fmt::Debug for Func {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}#{}", self.0.name, self.0.oid)
    }
}

/// Every entry, a slice per module.
static TABLES: &[&[Entry]] = &[
    float::TABLE,
    erf::TABLE,
    sizes::TABLE,
    storage::TABLE,
    storage::OF_DATABASE,
    storage::OF_FORK,
    unicode::TABLE,
    unicode::CHECK,
    int::TABLE,
    numeric::TABLE,
    numeric::NULLABLE,
    string::TABLE,
    bytea::TABLE,
    hash::TABLE,
    md5::TABLE,
    any::TABLE,
    dates::TABLE,
    zoned::TABLE,
    zoned::ZONES,
    draws::CLOCKS,
    draws::TABLE,
    host::TABLE,
    objects::TABLE,
    objects::ASKED,
    share::TABLE,
    statistics::TABLE,
    statistics::PHASES,
    objects::SCHEMAS,
    objects::FORMAT_TYPE,
    acl::TABLE,
    rights::TABLE,
    schema::TABLE,
    schema::ASKED,
    schema::NUMBERED,
    encodings::TABLE,
    sequence::TABLE,
    encoding::TABLE,
    parts::NOW,
    parts::TABLE,
    parts::NAMED,
    overlaps::TABLE,
    format::TIMES,
    format::NUMBERS,
    format::INPUTS,
    json::TABLE,
    jsonpath::TABLE,
    escapes::TABLE,
    escapes::NULLABLE,
    regex::TABLE,
    net::TABLE,
    bits::TABLE,
    money::TABLE,
    name::TABLE,
    name::BYTE,
    vector::TABLE,
    vector::COSINE,
    search::TABLE,
    search::READ,
    search::RANKED[0],
    search::RANKED[1],
];

/// Whether a value of kind `given` is passed as `declared` without a cast.
fn passes(given: TypeKind, declared: TypeKind) -> bool {
    given == declared
        || (matches!(given, TypeKind::Varchar | TypeKind::Name) && declared == TypeKind::Text)
        || (given == TypeKind::Cidr && declared == TypeKind::Inet)
        || matches!(
            (given, declared),
            (TypeKind::Bit, TypeKind::Varbit) | (TypeKind::Varbit, TypeKind::Bit)
        )
}

impl Func {
    /// The function with this `pg_proc` OID, if the executor has it.
    pub fn by_oid(oid: u32) -> Option<Func> {
        Func::all().find(|f| f.0.oid == oid)
    }

    /// The function of this name that takes arguments of these kinds.
    pub fn named(name: &str, args: &[TypeKind]) -> Option<Func> {
        Func::all().find(|f| f.0.name == name && f.takes(args))
    }

    /// Every function.
    pub fn all() -> impl Iterator<Item = Func> {
        TABLES.iter().copied().flatten().map(Func)
    }

    /// The function that casts between two date or time types, two of
    /// network addresses, from `jsonb`, or to or from `bit`,
    /// `money` and `vector`.
    pub(crate) fn casting(from: TypeKind, to: TypeKind) -> Option<Func> {
        let oid = match from {
            TypeKind::Jsonb => json::cast(to),
            _ => zoned::cast(from, to)
                .or_else(|| net::cast(from, to))
                .or_else(|| bits::cast(from, to))
                .or_else(|| money::cast(from, to))
                .or_else(|| name::cast(from, to))
                .or_else(|| vector::cast(from, to)),
        };
        oid.and_then(Func::by_oid)
    }

    /// The function that cuts or fills up a `bit` or `bit varying` to its
    /// type's length, or says that a `vector` has another, given that and whether the cast is explicit.
    pub(crate) fn lengthening(kind: TypeKind) -> Option<Func> {
        let oid = bits::length(kind).or_else(|| vector::length(kind));
        oid.and_then(Func::by_oid)
    }

    /// The function that rounds a date or time type to a typmod.
    pub(crate) fn rounding(kind: TypeKind) -> Option<Func> {
        dates::rounding(kind).and_then(Func::by_oid)
    }

    /// The function that turns a date or timestamp into the type it is
    /// compared in with one of the other: a time that type cannot hold
    /// stays between its last finite one and the infinity.
    pub fn comparable(from: TypeKind, to: TypeKind) -> Option<Func> {
        let mut all = zoned::OTHERS.iter();
        all.find(|e| e.args == [from] && e.ret == to).map(Func)
    }

    /// `interval_in(text, typmod)`: a literal of a type with fields is read
    /// by them, as `INTERVAL '1' YEAR` is; a cast from text is not.
    pub fn interval_literal() -> Func {
        Func(&zoned::OTHERS[3])
    }

    /// Its `pg_proc` OID.
    pub fn oid(self) -> u32 {
        self.0.oid
    }

    /// Its SQL name.
    pub fn name(self) -> &'static str {
        self.0.name
    }

    /// The kinds of the arguments it declares.
    pub fn args(self) -> &'static [TypeKind] {
        self.0.args
    }

    /// Its result's type.
    pub fn ret(self) -> SqlType {
        SqlType::of(self.0.ret)
    }

    /// Whether a null argument makes its result null.
    pub fn is_strict(self) -> bool {
        !matches!(
            self.0.run,
            Run::Nulls(_) | Run::EachNulls(_) | Run::Any(_) | Run::Count(_) | Run::Share(_)
        )
    }

    /// Whether its result depends on the session or the moment, so that a
    /// call on constants is not computed when the query is planned.
    pub fn is_stable(self) -> bool {
        self.0.stable
    }

    /// Whether it depends on the session with `path` as its second
    /// argument, though not with every one.
    pub fn reads_zone(self, path: &Datum) -> bool {
        jsonpath::reads_zone(self, path)
    }

    /// Whether two calls on the same arguments may differ within one
    /// statement, so that every row needs its own.
    pub fn is_volatile(self) -> bool {
        matches!(self.0.run, Run::Each(..) | Run::EachNulls(_))
    }

    /// Whether a call does something beside giving a value, sets or waits, so that it is made
    /// once for each row that is asked for, and for no other.
    pub fn acts(self) -> bool {
        let name = self.0.name;
        matches!(
            name,
            "set_config"
                | "pg_export_snapshot"
                | "nextval"
                | "setval"
                | "currval"
                | "lastval"
                | "pg_sequence_last_value"
        ) || name.starts_with("pg_sleep")
            || name.starts_with("pscale_")
    }

    /// Whether it is `nextval`.
    pub(crate) fn takes_numbers(self) -> bool {
        self.0.name == "nextval"
    }

    /// Whether it may be null though no argument is.
    pub fn may_be_null(self) -> bool {
        !matches!(self.0.run, Run::Strict(..) | Run::Each(..) | Run::Count(_))
    }

    /// Whether it takes arguments of these kinds.
    pub fn takes(self, args: &[TypeKind]) -> bool {
        let declared = self.0.args;
        let more = matches!(self.0.run, Run::Any(_) | Run::Count(_) | Run::Share(_));
        (args.len() == declared.len() || (args.len() > declared.len() && more))
            && args.iter().zip(declared).all(|(g, d)| passes(*g, *d))
    }

    /// The function over one row's arguments.
    pub fn call(self, args: &[Datum], env: &Env<'_>) -> Result<Datum> {
        match self.0.run {
            Run::Strict(..) | Run::Partial(..) | Run::Each(..) | Run::Row(_)
                if args.iter().any(Datum::is_null) =>
            {
                Ok(Datum::Null)
            }
            Run::Strict(_, row)
            | Run::Partial(_, row)
            | Run::Each(_, row)
            | Run::Row(row)
            | Run::Nulls(row)
            | Run::EachNulls(row) => row(args, env),
            Run::Any(f) => cell::any_row(f, args, env),
            Run::Count(nulls) => {
                let n = args.iter().filter(|d| d.is_null() == nulls).count();
                Ok(Datum::Int4(n as i32))
            }
            Run::Share(of) => share::row(of, args, env),
        }
    }

    /// Whether it runs over a batch at once.
    pub(crate) fn has_kernel(self) -> bool {
        !matches!(self.0.run, Run::Row(_) | Run::Nulls(_) | Run::EachNulls(_))
    }

    /// The function over the rows `sel` of a batch of `n`; it has a kernel.
    pub(crate) fn kernel(
        self,
        args: &[Val<'_>],
        n: usize,
        sel: Sel<'_>,
        env: &Env<'_>,
    ) -> Result<Val<'static>> {
        if let Run::Share(of) = self.0.run {
            // What type a null is of counts.
            return share::batch(of, args, n, sel, env);
        }
        let same = |a: &Val<'_>| match a {
            Val::Const(d, _) => Some(d.clone()),
            Val::Col(_) => None,
        };
        if self.is_strict() && args.iter().any(|a| matches!(a, Val::Const(Datum::Null, _))) {
            return Ok(Val::Const(Datum::Null, self.ret()));
        }
        if !self.is_volatile()
            && let Some(d) = args.iter().map(same).collect::<Option<Vec<_>>>()
        {
            return Ok(Val::Const(self.call(&d, env)?, self.ret()));
        }
        match self.0.run {
            Run::Strict(batch, _) | Run::Partial(batch, _) | Run::Each(batch, _) => {
                batch(args, n, sel, env)
            }
            Run::Any(f) => cell::any_batch(f, args, n, sel, env),
            Run::Count(nulls) => cell::count(nulls, args, n, sel),
            Run::Row(_) | Run::Nulls(_) | Run::EachNulls(_) | Run::Share(_) => {
                unreachable!("{self:?} has no kernel")
            }
        }
    }
}

/// Entries of strict functions. Each line is the OID, the name, the
/// arguments as they are bound in the body, the result's type and the
/// body: an expression of the result, or, after `|out|` (and `env`), of
/// `Result<()>` that writes the result to `out`; after `|out| or null` of
/// `Result<bool>`, whether there is one.
macro_rules! table {
    ($($oid:literal $name:literal ($($a:ident: $k:ident),*) -> $r:ident $(|$out:ident| $(or $null:ident)?)? = $body:expr;)*) => {
        pub(super) static TABLE: &[$crate::func::Entry] = &[$(
            $crate::func::Entry {
                oid: $oid,
                name: $name,
                args: &[$(<$k as $crate::func::kernel::Arg>::KIND),*],
                ret: <$r as $crate::func::kernel::Arg>::KIND,
                stable: false,
                run: table!(@run ($($a: $k),*) $r $(|$out| $(or $null)?)? $body),
            },
        )*];
    };
    (@run ($($a:ident: $k:ident),*) $r:ident |$out:ident| or $null:ident $body:expr) => {
        $crate::func::Run::Partial(
            |args, n, sel, env| {
                let mut each = args.iter();
                $(let $a = $crate::func::kernel::Reader::<$k>::new(each.next().expect("an argument"));)*
                let ty = <$r as $crate::func::kernel::Arg>::KIND;
                $crate::func::kernel::some_bytes(ty, args, n, sel, env.budget, |i, $out| {
                    $(let $a = $a.get(i);)*
                    $body
                })
            },
            |args, env| {
                let mut each = args.iter();
                $(let $a = <$k as $crate::func::kernel::Arg>::of(each.next().expect("an argument"));)*
                let ty = <$r as $crate::func::kernel::Arg>::KIND;
                $crate::func::kernel::one_or_null(ty, env.budget, |$out| $body)
            },
        )
    };
    (@run ($($a:ident: $k:ident),*) $r:ident |$out:ident| $body:expr) => {
        $crate::func::Run::Strict(
            |args, n, sel, env| {
                let mut each = args.iter();
                $(let $a = $crate::func::kernel::Reader::<$k>::new(each.next().expect("an argument"));)*
                let _ = &mut each;
                let ty = <$r as $crate::func::kernel::Arg>::KIND;
                $crate::func::kernel::bytes(ty, args, n, sel, env.budget, |_i, $out| {
                    $(let $a = $a.get(_i);)*
                    $body
                })
            },
            |args, env| {
                let mut each = args.iter();
                $(let $a = <$k as $crate::func::kernel::Arg>::of(each.next().expect("an argument"));)*
                let _ = &mut each;
                $crate::func::kernel::one(<$r as $crate::func::kernel::Arg>::KIND, env.budget, |$out| $body)
            },
        )
    };
    (@run ($($a:ident: $k:ident),*) $r:ident $body:expr) => {
        $crate::func::Run::Strict(
            |args, n, sel, _| {
                let mut each = args.iter();
                $(let $a = $crate::func::kernel::Reader::<$k>::new(each.next().expect("an argument"));)*
                let _ = &mut each;
                $crate::func::kernel::fixed::<$r>(args, n, sel, |_i| {
                    $(let $a = $a.get(_i);)*
                    $body
                })
            },
            |args, _| {
                let mut each = args.iter();
                $(let $a = <$k as $crate::func::kernel::Arg>::of(each.next().expect("an argument"));)*
                let _ = &mut each;
                let v: $crate::error::Result<<$r as $crate::func::kernel::Ret>::Item> = $body;
                v.map(<$r as $crate::func::kernel::Ret>::datum)
            },
        )
    };
}
use table;
