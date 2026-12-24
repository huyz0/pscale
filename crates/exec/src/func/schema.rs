//! The functions of `information_schema` that say what a type's modifier means
//! (`information_schema.sql`).

use super::kernel::{Arg, Int4, Int8, Reader, Ret, partial};
use super::objects::asked;
use super::zoned::zoned;
use super::{Entry, Run};
use crate::batch::Column;
use crate::error::Result;
use crate::scalar::ops::int_out_of_range;
use crate::types::{Datum, TypeKind};

/// `oid`.
struct Oid;

impl Arg for Oid {
    const KIND: TypeKind = TypeKind::Oid;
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
            Datum::Oid(v) => (*v).into(),
            _ => unreachable!("{d:?} is of another type"),
        }
    }
}

/// The longest text there is, in bytes, as the standard's views show it.
const LONGEST: i32 = 1 << 30;

/// A number of characters or of digits that `made` is, unless it is too large for one.
fn number(made: Option<i32>) -> Result<Option<i32>> {
    match made {
        None => Err(int_out_of_range(TypeKind::Int4)),
        made => Ok(made),
    }
}

fn characters(ty: i64, typmod: i32) -> Result<Option<i32>> {
    match ty {
        _ if typmod == -1 => Ok(None),
        1042 | 1043 => number(typmod.checked_sub(4)),
        1560 | 1562 => Ok(Some(typmod)),
        _ => Ok(None),
    }
}

fn octets(ty: i64, typmod: i32) -> Result<Option<i32>> {
    match ty {
        25 | 1042 | 1043 if typmod == -1 => Ok(Some(LONGEST)),
        // As many as UTF8 has for one.
        25 | 1042 | 1043 => match characters(ty, typmod)? {
            Some(n) => number(n.checked_mul(4)),
            None => Ok(None),
        },
        _ => Ok(None),
    }
}

/// The digits of a number, in the base that [`radix`] says.
fn precision(ty: i64, typmod: i32) -> Result<Option<i32>> {
    Ok(match ty {
        21 => Some(16),
        23 => Some(32),
        20 => Some(64),
        1700 if typmod != -1 => number(typmod.checked_sub(4))?.map(|n| (n >> 16) & 0xFFFF),
        700 => Some(24),
        701 => Some(53),
        _ => None,
    })
}

fn radix(ty: i64) -> Option<i32> {
    match ty {
        20 | 21 | 23 | 700 | 701 => Some(2),
        1700 => Some(10),
        _ => None,
    }
}

fn scale(ty: i64, typmod: i32) -> Result<Option<i32>> {
    Ok(match ty {
        20 | 21 | 23 => Some(0),
        1700 if typmod != -1 => number(typmod.checked_sub(4))?.map(|n| n & 0xFFFF),
        _ => None,
    })
}

/// The digits of a second's fraction.
fn fraction(ty: i64, typmod: i32) -> Option<i32> {
    match ty {
        1082 => Some(0),
        1083 | 1114 | 1184 | 1266 if typmod < 0 => Some(6),
        1083 | 1114 | 1184 | 1266 => Some(typmod),
        1186 if typmod < 0 || typmod & 0xFFFF == 0xFFFF => Some(6),
        1186 => Some(typmod & 0xFFFF),
        _ => None,
    }
}

zoned! { TABLE;
    12416 "_pg_char_max_length" (ty: Oid, typmod: Int4) -> Int4 Partial false |_env| =
        characters(ty, typmod);
    12417 "_pg_char_octet_length" (ty: Oid, typmod: Int4) -> Int4 Partial false |_env| =
        octets(ty, typmod);
    12419 "_pg_numeric_precision" (ty: Oid, typmod: Int4) -> Int4 Partial false |_env| =
        precision(ty, typmod);
    12420 "_pg_numeric_precision_radix" (ty: Oid, _typmod: Int4) -> Int4 Partial false |_env| =
        Ok(radix(ty));
    12421 "_pg_numeric_scale" (ty: Oid, typmod: Int4) -> Int4 Partial false |_env| =
        scale(ty, typmod);
    12422 "_pg_datetime_precision" (ty: Oid, typmod: Int4) -> Int4 Partial false |_env| =
        Ok(fraction(ty, typmod));
}

/// `nameconcatoid`: the name, as much of it as there is room for, and the number.
fn numbered(name: &str, oid: u32) -> String {
    /// The longest name.
    const ROOM: usize = 63;
    let end = format!("_{oid}");
    let mut at = name.len().min(ROOM - end.len());
    while !name.is_char_boundary(at) {
        at -= 1;
    }
    format!("{}{end}", &name[..at])
}

pub(super) static NUMBERED: &[Entry] = &[Entry {
    oid: 266,
    name: "nameconcatoid",
    args: &[TypeKind::Name, TypeKind::Oid],
    ret: TypeKind::Name,
    stable: false,
    run: Run::Row(|args, _| {
        Ok(match args {
            [Datum::Text(name), Datum::Oid(oid)] => Datum::Text(numbered(name, *oid).into()),
            _ => Datum::Null,
        })
    }),
}];

pub(super) static ASKED: &[Entry] = asked! {
    12413 "_pg_index_position" (Oid, Int2) -> Int4;
    12423 "_pg_interval_type" (Oid, Int4) -> Text;
};
