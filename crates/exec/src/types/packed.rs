//! Values as the bytes that row values and arrays hold: little-endian, a
//! `uuid` its own bytes, strings and `bytea` theirs without a length.

use std::cmp::Ordering;

use super::{Datum, Interval, Numeric, TimeTz, TypeKind, bpchar_trim, float8_cmp};
use crate::scalar::bits::Bits;
use crate::scalar::numeric;
use crate::scalar::vector::Vector;

/// The bytes a packed value of a kind takes; `None` where values differ in
/// length.
#[inline]
pub(crate) const fn width(kind: TypeKind) -> Option<usize> {
    Some(match kind {
        _ if kind.is_oid() => 4,
        TypeKind::Bool | TypeKind::Char => 1,
        TypeKind::Int2 => 2,
        TypeKind::Int4 | TypeKind::Date | TypeKind::Float4 => 4,
        TypeKind::Int8
        | TypeKind::Float8
        | TypeKind::Time
        | TypeKind::Macaddr
        | TypeKind::Macaddr8
        | TypeKind::Money
        | TypeKind::Timestamp
        | TypeKind::TimestampTz => 8,
        TypeKind::TimeTz => 12,
        TypeKind::Uuid | TypeKind::Interval => 16,
        TypeKind::Numeric => 18,
        _ => return None,
    })
}

/// The first `N` bytes of `b`, which has them.
#[inline(always)]
pub(crate) fn le<const N: usize>(b: &[u8]) -> [u8; N] {
    let mut a = [0; N];
    a.copy_from_slice(&b[..N]);
    a
}

/// Appends a value; nothing for null.
pub(crate) fn pack(d: &Datum, out: &mut Vec<u8>) {
    match d {
        Datum::Null => {}
        Datum::Bool(b) => out.push(u8::from(*b)),
        Datum::Int2(x) => out.extend_from_slice(&x.to_le_bytes()),
        Datum::Int4(x) | Datum::Date(x) => out.extend_from_slice(&x.to_le_bytes()),
        Datum::Word(TypeKind::Char, x) => out.push(*x as u8),
        Datum::Word(kind, x) if kind.is_oid() => out.extend_from_slice(&(*x as u32).to_le_bytes()),
        Datum::Int8(x)
        | Datum::Time(x)
        | Datum::Timestamp(x)
        | Datum::TimestampTz(x)
        | Datum::Word(_, x) => {
            out.extend_from_slice(&x.to_le_bytes());
        }
        Datum::TimeTz(x) => pack_timetz(*x, out),
        Datum::Interval(x) => pack_interval(*x, out),
        Datum::Oid(x) => out.extend_from_slice(&x.to_le_bytes()),
        Datum::Float4(x) => out.extend_from_slice(&x.to_le_bytes()),
        Datum::Float8(x) => out.extend_from_slice(&x.to_le_bytes()),
        Datum::Uuid(x) => out.extend_from_slice(x),
        Datum::Numeric(x) => pack_numeric(*x, out),
        Datum::Text(s) | Datum::Bpchar(s) | Datum::Json(s) | Datum::JsonPath(s) => {
            out.extend_from_slice(s.as_bytes());
        }
        Datum::Bytea(b) | Datum::Array(b) | Datum::Jsonb(b) | Datum::Packed(_, b) => {
            out.extend_from_slice(b)
        }
    }
}

pub(crate) fn pack_timetz(x: TimeTz, out: &mut Vec<u8>) {
    out.extend_from_slice(&x.micros.to_le_bytes());
    out.extend_from_slice(&x.zone.to_le_bytes());
}

pub(crate) fn pack_interval(x: Interval, out: &mut Vec<u8>) {
    out.extend_from_slice(&x.micros.to_le_bytes());
    out.extend_from_slice(&x.days.to_le_bytes());
    out.extend_from_slice(&x.months.to_le_bytes());
}

pub(crate) fn pack_numeric(x: Numeric, out: &mut Vec<u8>) {
    out.extend_from_slice(&x.mantissa.to_le_bytes());
    out.extend_from_slice(&x.scale.to_le_bytes());
}

#[inline]
pub(crate) fn timetz(b: &[u8]) -> TimeTz {
    TimeTz {
        micros: i64::from_le_bytes(le(b)),
        zone: i32::from_le_bytes(le(&b[8..])),
    }
}

#[inline]
pub(crate) fn interval(b: &[u8]) -> Interval {
    Interval {
        micros: i64::from_le_bytes(le(b)),
        days: i32::from_le_bytes(le(&b[8..])),
        months: i32::from_le_bytes(le(&b[12..])),
    }
}

#[inline]
pub(crate) fn numeric(b: &[u8]) -> Numeric {
    Numeric {
        mantissa: i128::from_le_bytes(le(b)),
        scale: u16::from_le_bytes(le(&b[16..])),
    }
}

/// The value of a kind that `b` holds, which has its width.
pub(crate) fn unpack(kind: TypeKind, b: &[u8]) -> Datum {
    let int4 = || i32::from_le_bytes(le(b));
    let int8 = || i64::from_le_bytes(le(b));
    let text = || String::from_utf8_lossy(b).into();
    match kind {
        TypeKind::Bool => Datum::Bool(b[0] != 0),
        TypeKind::Int2 => Datum::Int2(i16::from_le_bytes(le(b))),
        TypeKind::Int4 => Datum::Int4(int4()),
        TypeKind::Date => Datum::Date(int4()),
        TypeKind::Oid => Datum::Oid(u32::from_le_bytes(le(b))),
        TypeKind::Float4 => Datum::Float4(f32::from_le_bytes(le(b))),
        TypeKind::Float8 => Datum::Float8(f64::from_le_bytes(le(b))),
        TypeKind::Int8 => Datum::Int8(int8()),
        TypeKind::Time => Datum::Time(int8()),
        TypeKind::Macaddr | TypeKind::Macaddr8 | TypeKind::Money => Datum::Word(kind, int8()),
        TypeKind::Char => Datum::Word(kind, b[0].into()),
        TypeKind::Regproc
        | TypeKind::Regprocedure
        | TypeKind::Regoper
        | TypeKind::Regoperator
        | TypeKind::Regclass
        | TypeKind::Regtype
        | TypeKind::Regrole
        | TypeKind::Regnamespace
        | TypeKind::Regcollation
        | TypeKind::Regconfig
        | TypeKind::Regdictionary
        | TypeKind::Xid
        | TypeKind::Cid => Datum::Word(kind, u32::from_le_bytes(le(b)).into()),
        TypeKind::Inet
        | TypeKind::Cidr
        | TypeKind::Bit
        | TypeKind::Varbit
        | TypeKind::Vector
        | TypeKind::Tsvector
        | TypeKind::Tsquery
        | TypeKind::Int2Vector
        | TypeKind::OidVector
        | TypeKind::Record => Datum::Packed(kind, b.into()),
        TypeKind::Timestamp => Datum::Timestamp(int8()),
        TypeKind::TimestampTz => Datum::TimestampTz(int8()),
        TypeKind::TimeTz => Datum::TimeTz(timetz(b)),
        TypeKind::Interval => Datum::Interval(interval(b)),
        TypeKind::Uuid => Datum::Uuid(le(b)),
        TypeKind::Numeric => Datum::Numeric(numeric(b)),
        TypeKind::Bytea => Datum::Bytea(b.into()),
        TypeKind::Bpchar => Datum::Bpchar(text()),
        TypeKind::Array(_) => Datum::Array(b.into()),
        TypeKind::Json => Datum::Json(text()),
        TypeKind::JsonPath => Datum::JsonPath(text()),
        TypeKind::Jsonb => Datum::Jsonb(b.into()),
        TypeKind::Text
        | TypeKind::Varchar
        | TypeKind::Name
        | TypeKind::Void
        | TypeKind::PgNodeTree
        | TypeKind::Bm25Query
        | TypeKind::AclItem => Datum::Text(text()),
    }
}

/// Whether two values of a kind are equal only if their bytes are.
#[inline]
pub(crate) const fn is_bytewise(kind: TypeKind) -> bool {
    !matches!(
        kind,
        TypeKind::Float4
            | TypeKind::Float8
            | TypeKind::Numeric
            | TypeKind::Interval
            | TypeKind::Bpchar
            | TypeKind::Jsonb
            | TypeKind::Vector
            | TypeKind::Tsquery
            | TypeKind::Record
            | TypeKind::Array(_)
    )
}

/// Runs `$body` with `$cmp` the comparison of two packed values of
/// `$kind`, each kind's its own copy so that a loop in it is specialised.
macro_rules! with_cmp {
    ($kind:expr, |$cmp:ident| $body:expr) => {{
        use $crate::types::TypeKind as K;
        use $crate::types::packed::compare as c;
        match $kind {
            K::Int2 => {
                let $cmp = c::int2;
                $body
            }
            K::Int4 | K::Date => {
                let $cmp = c::int4;
                $body
            }
            K::Int8
            | K::Time
            | K::Timestamp
            | K::TimestampTz
            | K::Macaddr
            | K::Macaddr8
            | K::Money => {
                let $cmp = c::int8;
                $body
            }
            k if k.is_oid() => {
                let $cmp = c::oid;
                $body
            }
            K::Float4 => {
                let $cmp = c::float4;
                $body
            }
            K::Float8 => {
                let $cmp = c::float8;
                $body
            }
            K::Numeric => {
                let $cmp = c::numeric;
                $body
            }
            K::Interval => {
                let $cmp = c::interval;
                $body
            }
            K::TimeTz => {
                let $cmp = c::timetz;
                $body
            }
            K::Bpchar => {
                let $cmp = c::bpchar;
                $body
            }
            K::Bit | K::Varbit => {
                let $cmp = c::bits;
                $body
            }
            K::Jsonb => {
                let $cmp = c::jsonb;
                $body
            }
            K::Int2Vector => {
                let $cmp = $crate::types::array::compare;
                $body
            }
            K::OidVector => {
                let $cmp = c::numbers;
                $body
            }
            K::Record => {
                let $cmp = $crate::types::record::compare;
                $body
            }
            K::Vector => {
                let $cmp = c::vector;
                $body
            }
            k if $crate::scalar::search::is(k) => {
                let $cmp = |a: &[u8], b: &[u8]| $crate::scalar::search::compare(k, a, b);
                $body
            }
            _ => {
                let $cmp = c::bytes;
                $body
            }
        }
    }};
}
pub(crate) use with_cmp;

/// Postgres's order of two packed values, by kind.
pub(crate) mod compare {
    use super::*;

    macro_rules! ints {
        ($($name:ident $int:ty;)*) => {$(
            #[inline(always)]
            pub(crate) fn $name(a: &[u8], b: &[u8]) -> Ordering {
                <$int>::from_le_bytes(le(a)).cmp(&<$int>::from_le_bytes(le(b)))
            }
        )*};
    }
    ints! {
        int2 i16;
        int4 i32;
        int8 i64;
        oid u32;
    }

    #[inline(always)]
    pub(crate) fn float4(a: &[u8], b: &[u8]) -> Ordering {
        let f = |b| f64::from(f32::from_le_bytes(le(b)));
        float8_cmp(f(a), f(b))
    }

    #[inline(always)]
    pub(crate) fn float8(a: &[u8], b: &[u8]) -> Ordering {
        float8_cmp(f64::from_le_bytes(le(a)), f64::from_le_bytes(le(b)))
    }

    #[inline(always)]
    pub(crate) fn numeric(a: &[u8], b: &[u8]) -> Ordering {
        numeric::cmp(super::numeric(a), super::numeric(b))
    }

    #[inline(always)]
    pub(crate) fn interval(a: &[u8], b: &[u8]) -> Ordering {
        super::interval(a).span().cmp(&super::interval(b).span())
    }

    #[inline(always)]
    pub(crate) fn timetz(a: &[u8], b: &[u8]) -> Ordering {
        super::timetz(a).key().cmp(&super::timetz(b).key())
    }

    #[inline(always)]
    pub(crate) fn bpchar(a: &[u8], b: &[u8]) -> Ordering {
        bpchar_trim(a).cmp(bpchar_trim(b))
    }

    #[inline(always)]
    pub(crate) fn jsonb(a: &[u8], b: &[u8]) -> Ordering {
        crate::types::jsonb::compare(a, b)
    }

    #[inline(always)]
    pub(crate) fn bits(a: &[u8], b: &[u8]) -> Ordering {
        Bits::of(a).cmp(&Bits::of(b))
    }

    #[inline(always)]
    pub(crate) fn vector(a: &[u8], b: &[u8]) -> Ordering {
        Vector::of(a).cmp(&Vector::of(b))
    }

    /// `btoidvectorcmp`: the shorter first.
    #[inline(always)]
    pub(crate) fn numbers(a: &[u8], b: &[u8]) -> Ordering {
        a.len()
            .cmp(&b.len())
            .then_with(|| crate::types::array::compare(a, b))
    }

    /// `boolean`, `uuid`, `text`, `bytea`, `inet` and `cidr`.
    #[inline(always)]
    pub(crate) fn bytes(a: &[u8], b: &[u8]) -> Ordering {
        a.cmp(b)
    }
}
