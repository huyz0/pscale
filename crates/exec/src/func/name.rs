//! The functions of `"char"`, and those of `name` that are not functions of `text`.

use super::kernel::{Arg, Int4, Int8, Ret, Text};
use super::table;
use crate::batch::{Column, Values};
use crate::scalar::name::{char_int, int_char, parse_char};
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

/// The function that casts to or from `"char"`, but for texts.
pub(super) fn cast(from: TypeKind, to: TypeKind) -> Option<u32> {
    match (from, to) {
        (TypeKind::Char, TypeKind::Int4) => Some(77),
        (TypeKind::Int4, TypeKind::Char) => Some(78),
        _ => None,
    }
}
