//! One value of a column: as a datum, packed, and as its bytes compare.

use std::cmp::Ordering;

use super::{Column, Values};
use crate::scalar::bits::Bits;
use crate::scalar::search;
use crate::scalar::vector::Vector;
use crate::types::{Datum, TimeTz, TypeKind, array, bpchar_trim, jsonb, packed, record};

impl Column {
    /// Drops all rows but those at `rows`, ascending, in place.
    pub fn keep(&mut self, rows: &[u32]) {
        fn pack<T: Copy>(v: &mut Vec<T>, rows: &[u32]) {
            for (to, &from) in rows.iter().enumerate() {
                v[to] = v[from as usize];
            }
            v.truncate(rows.len());
        }
        match &mut self.values {
            Values::Bool(v) => pack(v, rows),
            Values::I16(v) => pack(v, rows),
            Values::I32(v) => pack(v, rows),
            Values::I64(v) => pack(v, rows),
            Values::F32(v) => pack(v, rows),
            Values::F64(v) => pack(v, rows),
            Values::U128(v) => pack(v, rows),
            Values::Interval(v) => pack(v, rows),
            Values::Numeric(v) => pack(v, rows),
            Values::Bytes { offsets, data } => {
                let mut end = 0;
                for (to, &from) in rows.iter().enumerate() {
                    // Not overwritten yet: `to` is at most `from`.
                    let (a, b) = (offsets[from as usize], offsets[from as usize + 1]);
                    data.copy_within(a as usize..b as usize, end);
                    offsets[to] = end as u32;
                    end += (b - a) as usize;
                }
                offsets[rows.len()] = end as u32;
                offsets.truncate(rows.len() + 1);
                data.truncate(end);
            }
        }
        if let Some(bits) = &mut self.validity {
            for (to, &from) in rows.iter().enumerate() {
                bits.set(to, bits.get(from as usize));
            }
            bits.truncate(rows.len());
        }
    }

    /// Row `i` of a byte column as comparisons, hashes and sorts see it:
    /// a `char(n)` without its trailing blanks.
    #[inline]
    pub fn key_bytes(&self, i: usize) -> &[u8] {
        let b = self.values.bytes(i);
        if self.ty.kind == TypeKind::Bpchar {
            bpchar_trim(b)
        } else {
            b
        }
    }

    /// Whether row `i` of a byte column equals row `j` of `other`, of this
    /// type; both are valid.
    #[inline]
    pub fn bytes_equal(&self, i: usize, other: &Column, j: usize) -> bool {
        let (a, b) = (self.values.bytes(i), other.values.bytes(j));
        match self.ty.kind {
            TypeKind::Array(_) => array::equal(a, b),
            TypeKind::Record => record::compare(a, b).is_eq(),
            TypeKind::Jsonb => jsonb::equal(a, b),
            TypeKind::Bpchar => bpchar_trim(a) == bpchar_trim(b),
            TypeKind::Vector => Vector::of(a) == Vector::of(b),
            k if search::is(k) => search::equal(k, a, b),
            _ => a == b,
        }
    }

    /// Postgres's order of the same two.
    #[inline]
    pub fn compare_bytes(&self, i: usize, other: &Column, j: usize) -> Ordering {
        let (a, b) = (self.values.bytes(i), other.values.bytes(j));
        match self.ty.kind {
            TypeKind::Array(_) | TypeKind::Int2Vector => array::compare(a, b),
            TypeKind::Record => record::compare(a, b),
            TypeKind::Jsonb => jsonb::compare(a, b),
            TypeKind::Bpchar => bpchar_trim(a).cmp(bpchar_trim(b)),
            TypeKind::Bit | TypeKind::Varbit => Bits::of(a).cmp(&Bits::of(b)),
            TypeKind::Vector => Vector::of(a).cmp(&Vector::of(b)),
            k if search::is(k) => search::compare(k, a, b),
            TypeKind::OidVector => packed::compare::numbers(a, b),
            _ => a.cmp(b),
        }
    }

    /// Appends row `i`, which is valid, as arrays pack it.
    pub(crate) fn pack(&self, i: usize, out: &mut Vec<u8>) {
        match (&self.values, self.ty.kind) {
            (Values::Bool(v), _) => out.push(v[i]),
            (Values::I16(v), _) => out.extend_from_slice(&v[i].to_le_bytes()),
            (Values::I32(v), _) => out.extend_from_slice(&v[i].to_le_bytes()),
            (Values::I64(v), k) if k.is_oid() => {
                out.extend_from_slice(&(v[i] as u32).to_le_bytes())
            }
            (Values::I64(v), TypeKind::Char) => out.push(v[i] as u8),
            (Values::I64(v), _) => out.extend_from_slice(&v[i].to_le_bytes()),
            (Values::F32(v), _) => out.extend_from_slice(&v[i].to_le_bytes()),
            (Values::F64(v), _) => out.extend_from_slice(&v[i].to_le_bytes()),
            (Values::U128(v), TypeKind::TimeTz) => {
                packed::pack_timetz(TimeTz::from_key(v[i]), out);
            }
            (Values::U128(v), _) => out.extend_from_slice(&v[i].to_be_bytes()),
            (Values::Interval(v), _) => packed::pack_interval(v[i], out),
            (Values::Numeric(v), _) => packed::pack_numeric(v[i], out),
            (Values::Bytes { .. }, _) => out.extend_from_slice(self.values.bytes(i)),
        }
    }

    /// Row `i` as a value.
    pub fn datum(&self, i: usize) -> Datum {
        if !self.is_valid(i) {
            return Datum::Null;
        }
        match (&self.values, self.ty.kind) {
            (Values::Bool(v), _) => Datum::Bool(v[i] != 0),
            (Values::I16(v), _) => Datum::Int2(v[i]),
            (Values::I32(v), TypeKind::Date) => Datum::Date(v[i]),
            (Values::I32(v), _) => Datum::Int4(v[i]),
            (Values::I64(v), TypeKind::Timestamp) => Datum::Timestamp(v[i]),
            (Values::I64(v), TypeKind::TimestampTz) => Datum::TimestampTz(v[i]),
            (Values::I64(v), TypeKind::Time) => Datum::Time(v[i]),
            (Values::I64(v), TypeKind::Oid) => Datum::Oid(v[i] as u32),
            (Values::I64(v), k) if k.is_oid() => Datum::Word(k, v[i]),
            (
                Values::I64(v),
                k @ (TypeKind::Macaddr | TypeKind::Macaddr8 | TypeKind::Money | TypeKind::Char),
            ) => Datum::Word(k, v[i]),
            (Values::I64(v), _) => Datum::Int8(v[i]),
            (Values::F32(v), _) => Datum::Float4(v[i]),
            (Values::F64(v), _) => Datum::Float8(v[i]),
            (Values::Numeric(v), _) => Datum::Numeric(v[i]),
            (Values::Interval(v), _) => Datum::Interval(v[i]),
            (Values::U128(v), TypeKind::TimeTz) => Datum::TimeTz(TimeTz::from_key(v[i])),
            (Values::U128(v), _) => Datum::Uuid(v[i].to_be_bytes()),
            (Values::Bytes { .. }, TypeKind::Bytea) => Datum::Bytea(self.values.bytes(i).into()),
            (
                Values::Bytes { .. },
                k @ (TypeKind::Inet
                | TypeKind::Cidr
                | TypeKind::Bit
                | TypeKind::Varbit
                | TypeKind::Vector
                | TypeKind::Tsvector
                | TypeKind::Tsquery
                | TypeKind::Int2Vector
                | TypeKind::OidVector
                | TypeKind::Record),
            ) => Datum::Packed(k, self.values.bytes(i).into()),
            (Values::Bytes { .. }, TypeKind::Array(_)) => Datum::Array(self.values.bytes(i).into()),
            (Values::Bytes { .. }, TypeKind::Jsonb) => Datum::Jsonb(self.values.bytes(i).into()),
            (Values::Bytes { .. }, TypeKind::Json) => {
                Datum::Json(String::from_utf8_lossy(self.values.bytes(i)).into())
            }
            (Values::Bytes { .. }, TypeKind::JsonPath) => {
                Datum::JsonPath(String::from_utf8_lossy(self.values.bytes(i)).into())
            }
            (Values::Bytes { .. }, TypeKind::Bpchar) => {
                Datum::Bpchar(String::from_utf8_lossy(self.values.bytes(i)).into())
            }
            (Values::Bytes { .. }, _) => {
                Datum::Text(String::from_utf8_lossy(self.values.bytes(i)).into())
            }
        }
    }
}
