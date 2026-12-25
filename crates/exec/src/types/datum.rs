//! Single values.

use std::cmp::Ordering;

use super::array::ArrayRef;
use super::{Interval, Numeric, SqlType, TimeTz, TypeKind};

/// One value of a SQL type, or null.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Datum {
    /// SQL null, of whatever type the context gives it.
    Null,
    /// `boolean`.
    Bool(bool),
    /// `smallint`.
    Int2(i16),
    /// `integer`.
    Int4(i32),
    /// `bigint`.
    Int8(i64),
    /// `real`.
    Float4(f32),
    /// `double precision`.
    Float8(f64),
    /// `numeric`.
    Numeric(Numeric),
    /// `text` or `varchar`.
    Text(Box<str>),
    /// `char(n)`, with its padding, which comparisons ignore.
    Bpchar(Box<str>),
    /// `bytea`.
    Bytea(Box<[u8]>),
    /// `date`: days since 2000-01-01, as Postgres stores it.
    Date(i32),
    /// `time`: microseconds since midnight.
    Time(i64),
    /// `timetz`.
    TimeTz(TimeTz),
    /// `timestamp`: microseconds since 2000-01-01 00:00:00.
    Timestamp(i64),
    /// `timestamptz`: microseconds since 2000-01-01 00:00:00 UTC.
    TimestampTz(i64),
    /// `interval`.
    Interval(Interval),
    /// `uuid`.
    Uuid([u8; 16]),
    /// `oid`.
    Oid(u32),
    /// `json`: the text as it was given.
    Json(Box<str>),
    /// `jsonb`, as [`JsonbRef`](super::jsonb::JsonbRef) reads it.
    Jsonb(Box<[u8]>),
    /// `jsonpath`: its text, as `jsonpath_in` gives it.
    JsonPath(Box<str>),
    /// `macaddr` or `macaddr8`, as the number a column holds for it, which
    /// orders as the values do.
    Word(TypeKind, i64),
    /// `inet` or `cidr`, as the bytes [`Net::pack`](crate::scalar::net::Net::pack)
    /// writes, which order as the values do; `bit` or `bit varying`, as
    /// [`Bits`](crate::scalar::bits::Bits) reads it.
    Packed(TypeKind, Box<[u8]>),
    /// An array, as [`ArrayRef`] reads it.
    Array(Box<[u8]>),
}

impl Datum {
    /// A string's, a `bytea`'s, an array's or a JSON value's bytes.
    #[inline]
    pub fn bytes(&self) -> Option<&[u8]> {
        match self {
            Datum::Text(s) | Datum::Bpchar(s) | Datum::Json(s) | Datum::JsonPath(s) => {
                Some(s.as_bytes())
            }
            Datum::Bytea(b) | Datum::Array(b) | Datum::Jsonb(b) | Datum::Packed(_, b) => Some(b),
            _ => None,
        }
    }

    /// Whether this is null.
    pub fn is_null(&self) -> bool {
        matches!(self, Datum::Null)
    }

    /// The kind this value belongs to, or `None` for null.
    pub fn kind(&self) -> Option<TypeKind> {
        Some(match self {
            Datum::Null => return None,
            Datum::Bool(_) => TypeKind::Bool,
            Datum::Int2(_) => TypeKind::Int2,
            Datum::Int4(_) => TypeKind::Int4,
            Datum::Int8(_) => TypeKind::Int8,
            Datum::Float4(_) => TypeKind::Float4,
            Datum::Float8(_) => TypeKind::Float8,
            Datum::Numeric(_) => TypeKind::Numeric,
            Datum::Text(_) => TypeKind::Text,
            Datum::Bpchar(_) => TypeKind::Bpchar,
            Datum::Bytea(_) => TypeKind::Bytea,
            Datum::Date(_) => TypeKind::Date,
            Datum::Time(_) => TypeKind::Time,
            Datum::TimeTz(_) => TypeKind::TimeTz,
            Datum::Timestamp(_) => TypeKind::Timestamp,
            Datum::TimestampTz(_) => TypeKind::TimestampTz,
            Datum::Interval(_) => TypeKind::Interval,
            Datum::Uuid(_) => TypeKind::Uuid,
            Datum::Oid(_) => TypeKind::Oid,
            Datum::Json(_) => TypeKind::Json,
            Datum::Jsonb(_) => TypeKind::Jsonb,
            Datum::Word(kind, _) | Datum::Packed(kind, _) => *kind,
            Datum::JsonPath(_) => TypeKind::JsonPath,
            Datum::Array(b) => return ArrayRef::of(b).element().array(),
        })
    }

    fn is_text_array(&self) -> bool {
        matches!(self, Datum::Array(b) if ArrayRef::of(b).element() == TypeKind::Text)
    }

    /// Whether this value can stand for a column of type `ty`: null fits
    /// any type, a text value fits `text`, `varchar` and `name`, and an array of
    /// texts one of `varchar`s or `name`s.
    pub fn fits(&self, ty: SqlType) -> bool {
        match self.kind() {
            None => true,
            Some(TypeKind::Text) => {
                matches!(
                    ty.kind,
                    TypeKind::Text
                        | TypeKind::Varchar
                        | TypeKind::Name
                        | TypeKind::Void
                        | TypeKind::PgNodeTree
                        | TypeKind::Bm25Query
                        | TypeKind::AclItem
                )
            }
            Some(k) => {
                k == ty.kind
                    || self.is_text_array()
                        && ty
                            .element()
                            .is_some_and(|e| matches!(e.kind, TypeKind::Varchar | TypeKind::Name))
            }
        }
    }
}

/// Postgres's total order on `double precision` for sorting and grouping:
/// `NaN` equals itself and sorts above every other value, `-0 = 0`.
pub fn float8_cmp(a: f64, b: f64) -> Ordering {
    match (a.is_nan(), b.is_nan()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => a.partial_cmp(&b).unwrap_or(Ordering::Equal),
    }
}

/// A `char(n)` value without its trailing blanks, which its comparisons,
/// its hash and its cast to `text` ignore (`bpchartruelen`).
#[inline]
pub fn bpchar_trim(b: &[u8]) -> &[u8] {
    let mut rest = b;
    // Eight bytes at a time: the last byte that is not a blank is the
    // highest one set.
    while let Some((head, last)) = rest.split_last_chunk::<8>() {
        let set = u64::from_le_bytes(*last) ^ 0x2020_2020_2020_2020;
        if set != 0 {
            return &rest[..rest.len() - set.leading_zeros() as usize / 8];
        }
        rest = head;
    }
    while let Some((b' ', head)) = rest.split_last() {
        rest = head;
    }
    rest
}

#[cfg(test)]
mod tests {
    use super::bpchar_trim;

    #[test]
    fn trailing_blanks_of_any_count_are_cut_and_no_others() {
        for text in [
            "",
            "a",
            "ab c",
            "é",
            "a\t",
            "a!",
            "  x",
            "12345678",
            "123456789",
        ] {
            for blanks in 0..20 {
                let padded = format!("{text}{}", " ".repeat(blanks));
                assert_eq!(
                    bpchar_trim(padded.as_bytes()),
                    text.as_bytes(),
                    "{padded:?}"
                );
            }
        }
    }
}
