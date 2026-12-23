//! The functions of `varbit.c`.

use super::kernel::{Arg, Bool, Int4, Int8, Out, Strings, Text};
use super::table;
use crate::batch::Column;
use crate::error::{ExecError, Result, SqlState};
use crate::scalar::bits::Bits;
use crate::scalar::bits_made::{self as bits, Writer};
use crate::types::{Datum, TypeKind};

macro_rules! bits_kind {
    ($name:ident) => {
        #[doc = concat!("`", stringify!($name), "` arguments.")]
        pub(super) struct $name;

        impl Arg for $name {
            const KIND: TypeKind = TypeKind::$name;
            type Ref<'a> = Bits<'a>;
            type Rows<'a> = Strings<'a>;
            fn rows(c: &Column) -> Strings<'_> {
                Text::rows(c)
            }
            #[inline]
            fn at<'a: 'a>(rows: Strings<'a>, i: usize) -> Bits<'a> {
                Bits::of(Text::at(rows, i))
            }
            fn of(d: &Datum) -> Bits<'_> {
                Bits::of(Text::of(d))
            }
        }
    };
}

bits_kind!(Bit);
bits_kind!(Varbit);

table! {
    1683 "bit" (v: Int4, typmod: Int4) -> Bit |out| = from_int(v.into(), typmod, out);
    2075 "bit" (v: Int8, typmod: Int4) -> Bit |out| = from_int(v, typmod, out);
    1685 "bit" (a: Bit, n: Int4, explicit: Bool) -> Bit |out| = cut(a, 0, bits::to_length(a, n, explicit)?, out);
    6162 "bit_count" (a: Bit) -> Int8 = Ok(a.ones());
    1812 "bit_length" (a: Bit) -> Int4 = Ok(a.len() as i32);
    1673 "bitand" (a: Bit, b: Bit) -> Bit |out| = bits::combine(a, b, "AND", |a, b| a & b, room(a, out)?);
    1679 "bitcat" (a: Varbit, b: Varbit) -> Varbit |out| = join(a, b, out);
    1676 "bitnot" (a: Bit) -> Bit |out| = { bits::invert(a, room(a, out)?); Ok(()) };
    1674 "bitor" (a: Bit, b: Bit) -> Bit |out| = bits::combine(a, b, "OR", |a, b| a | b, room(a, out)?);
    1677 "bitshiftleft" (a: Bit, n: Int4) -> Bit |out| = { bits::shift(a, n.into(), room(a, out)?); Ok(()) };
    1678 "bitshiftright" (a: Bit, n: Int4) -> Bit |out| = { bits::shift(a, -i64::from(n), room(a, out)?); Ok(()) };
    1675 "bitxor" (a: Bit, b: Bit) -> Bit |out| = bits::combine(a, b, "XOR", |a, b| a ^ b, room(a, out)?);
    3032 "get_bit" (a: Bit, n: Int4) -> Int4 = Ok(a.get(n)?.into());
    1684 "int4" (a: Bit) -> Int4 = Ok(number(a, 32, "integer")? as u32 as i32);
    2076 "int8" (a: Bit) -> Int8 = Ok(number(a, 64, "bigint")? as i64);
    1681 "length" (a: Bit) -> Int4 = Ok(a.len() as i32);
    1682 "octet_length" (a: Bit) -> Int4 = Ok(a.data.len() as i32);
    3030 "overlay" (a: Bit, b: Bit, start: Int4, n: Int4) -> Bit |out| = overlay(a, b, start, n, out);
    3031 "overlay" (a: Bit, b: Bit, start: Int4) -> Bit |out| = overlay(a, b, start, b.len() as i32, out);
    1698 "position" (a: Bit, b: Bit) -> Int4 = Ok(a.position(b) as i32);
    3033 "set_bit" (a: Bit, n: Int4, to: Int4) -> Bit |out| = bits::set(a, n, to, room(a, out)?);
    1680 "substring" (a: Bit, start: Int4, n: Int4) -> Bit |out| = part(a, start, Some(n), out);
    1699 "substring" (a: Bit, start: Int4) -> Bit |out| = part(a, start, None, out);
    1687 "varbit" (a: Varbit, n: Int4, explicit: Bool) -> Varbit |out| = cut(a, 0, bits::to_most(a, n, explicit)?, out);
}

/// The buffer, with room for a value as long as `a`.
#[inline]
fn room<'o>(a: Bits<'_>, out: &'o mut Out<'_>) -> Result<&'o mut Vec<u8>> {
    out.spare(a.data.len() + 1)
}

/// `n` bits of `a` from `from` on, zeros for those it lacks.
fn cut(a: Bits<'_>, from: usize, n: usize, out: &mut Out<'_>) -> Result<()> {
    let mut w = Writer::new(out.spare(bits::size(n))?);
    w.bits(a.data, from, n);
    w.end();
    Ok(())
}

fn from_int(v: i64, typmod: i32, out: &mut Out<'_>) -> Result<()> {
    let n = bits::length(typmod);
    bits::from_int(v, n, out.spare(bits::size(n))?);
    Ok(())
}

fn join(a: Bits<'_>, b: Bits<'_>, out: &mut Out<'_>) -> Result<()> {
    let mut w = Writer::new(out.spare(bits::joined(a.len(), b.len())?)?);
    w.all(a);
    w.all(b);
    w.end();
    Ok(())
}

fn part(a: Bits<'_>, start: i32, n: Option<i32>, out: &mut Out<'_>) -> Result<()> {
    let (from, n) = bits::range(a, start, n)?;
    cut(a, from, n, out)
}

fn overlay(a: Bits<'_>, b: Bits<'_>, start: i32, n: i32, out: &mut Out<'_>) -> Result<()> {
    let (before, (from, after)) = bits::overlay(a, start, n)?;
    bits::joined(before, b.len())?;
    let mut w = Writer::new(out.spare(bits::joined(before + b.len(), after)?)?);
    w.bits(a.data, 0, before);
    w.all(b);
    w.bits(a.data, from, after);
    w.end();
    Ok(())
}

fn number(a: Bits<'_>, most: usize, name: &str) -> Result<u64> {
    a.number(most).ok_or_else(|| {
        ExecError::new(
            SqlState::NumericValueOutOfRange,
            format!("{name} out of range"),
        )
    })
}

/// The function that casts between a number and one of these types.
pub(super) fn cast(from: TypeKind, to: TypeKind) -> Option<u32> {
    match (from, to) {
        (TypeKind::Int4, TypeKind::Bit) => Some(1683),
        (TypeKind::Int8, TypeKind::Bit) => Some(2075),
        (TypeKind::Bit, TypeKind::Int4) => Some(1684),
        (TypeKind::Bit, TypeKind::Int8) => Some(2076),
        _ => None,
    }
}

/// The function that gives a value the length of its type.
pub(super) fn length(kind: TypeKind) -> Option<u32> {
    match kind {
        TypeKind::Bit => Some(1685),
        TypeKind::Varbit => Some(1687),
        _ => None,
    }
}
