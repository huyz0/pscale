//! The functions of `"char"`, and those of `name` that are not functions of `text`.

use super::kernel::{Arg, Int4, Int8, Reader, Ret, Text, partial};
use super::{Entry, Run, table};
use crate::batch::{Column, Values};
use crate::scalar::name::{LONGEST, char_int, int_char, parse_char};
use crate::types::{Datum, TypeKind};

/// `"char"` arguments and results, as numbers from 0 to 255.
pub(super) struct Char;

impl Arg for Char {
    const KIND: TypeKind = TypeKind::Char;
    type Ref<'a> = i64;
    type Rows<'a> = &'a [i64];
    fn rows(c: &Column) -> &[i64] {
        Int8::rows(c)
    }
    #[inline]
    fn at<'a: 'a>(rows: &'a [i64], i: usize) -> i64 {
        rows[i]
    }
    fn of(d: &Datum) -> i64 {
        match d {
            Datum::Word(_, v) => *v,
            _ => unreachable!("{d:?} is of another type"),
        }
    }
}

impl Ret for Char {
    type Item = i64;
    fn values(v: Vec<i64>) -> Values {
        Values::I64(v)
    }
    fn datum(v: i64) -> Datum {
        Datum::Word(TypeKind::Char, v)
    }
}

table! {
    944 "char" (s: Text) -> Char = Ok(parse_char(s).into());
    78 "char" (n: Int4) -> Char = int_char(n);
    77 "int4" (c: Char) -> Int4 = Ok(char_int(c));
}

/// The bytes of a `name`, counted from 0, those past its end being zeros. Its number is that of
/// `raw_array_subscript_handler`, which finds them in Postgres.
pub(super) static BYTE: &[Entry] = &[Entry {
    oid: 6180,
    name: "raw_array_subscript_handler",
    args: &[TypeKind::Name, TypeKind::Int4],
    ret: TypeKind::Char,
    stable: false,
    run: Run::Partial(
        |args, n, sel, _| {
            let names = Reader::<Text>::new(&args[0]);
            let at = Reader::<Int4>::new(&args[1]);
            partial::<Char>(args, n, sel, |i| Ok(byte(names.get(i), at.get(i))))
        },
        |args, _| {
            let found = byte(Text::of(&args[0]), Int4::of(&args[1]));
            Ok(found.map_or(Datum::Null, Char::datum))
        },
    ),
}];

fn byte(name: &[u8], at: i32) -> Option<i64> {
    let at = usize::try_from(at).ok().filter(|at| *at <= LONGEST)?;
    Some(name.get(at).copied().unwrap_or_default().into())
}

/// The function that casts to or from `"char"`, but for texts.
pub(super) fn cast(from: TypeKind, to: TypeKind) -> Option<u32> {
    match (from, to) {
        (TypeKind::Char, TypeKind::Int4) => Some(77),
        (TypeKind::Int4, TypeKind::Char) => Some(78),
        _ => None,
    }
}
