//! How one column of a row value is read.

use super::corrupt;
use crate::batch::Values;
use crate::error::Result;
use crate::types::TypeKind;
use crate::types::packed::{self, le};

/// How one column of a row value is read: skipped (fixed width or
/// length-prefixed), or appended to its column as one of the layouts.
#[derive(Clone, Copy, Debug)]
pub(super) enum Step {
    Skip(usize),
    SkipVar,
    Bool,
    I16,
    I32,
    I64,
    F64,
    Numeric,
    F32,
    Oid,
    Uuid,
    TimeTz,
    Interval,
    /// UTF-8, checked.
    Bytes,
    /// Any bytes.
    Bytea,
    /// A `jsonb` document, checked.
    Jsonb,
    /// An `inet`, a `cidr`, a `bit` or a `bit varying`, checked.
    Packed(TypeKind),
    /// A `macaddr`, checked.
    Mac,
    /// A `"char"`.
    Char,
    /// An array of elements of this kind, checked.
    Array(TypeKind),
}

impl Step {
    /// Whether what it reads has a length before it.
    pub(super) fn is_string(self) -> bool {
        matches!(
            self,
            Step::Bytes | Step::Bytea | Step::Jsonb | Step::Packed(_) | Step::Array(_)
        )
    }

    /// The step for a column of `kind`, appended if it is wanted (`keep`).
    pub(super) fn of(kind: TypeKind, keep: bool) -> Step {
        if !keep {
            return packed::width(kind).map_or(Step::SkipVar, Step::Skip);
        }
        match kind {
            TypeKind::Bool => Step::Bool,
            TypeKind::Int2 => Step::I16,
            TypeKind::Int4 | TypeKind::Date => Step::I32,
            TypeKind::Int8
            | TypeKind::Time
            | TypeKind::Macaddr8
            | TypeKind::Money
            | TypeKind::Timestamp
            | TypeKind::TimestampTz => Step::I64,
            TypeKind::Float4 => Step::F32,
            TypeKind::Float8 => Step::F64,
            _ if kind.is_oid() => Step::Oid,
            TypeKind::Uuid => Step::Uuid,
            TypeKind::TimeTz => Step::TimeTz,
            TypeKind::Interval => Step::Interval,
            TypeKind::Numeric => Step::Numeric,
            TypeKind::Bytea => Step::Bytea,
            TypeKind::Jsonb => Step::Jsonb,
            TypeKind::Inet
            | TypeKind::Cidr
            | TypeKind::Bit
            | TypeKind::Varbit
            | TypeKind::Int2Vector
            | TypeKind::OidVector
            | TypeKind::Vector
            | TypeKind::Tsvector
            | TypeKind::Tsquery
            | TypeKind::Record => Step::Packed(kind),
            TypeKind::Macaddr => Step::Mac,
            TypeKind::Char => Step::Char,
            TypeKind::Array(_) => Step::Array(kind.element().unwrap_or(kind)),
            _ => Step::Bytes,
        }
    }

    /// Its width if that is fixed, `None` for a string.
    pub(super) fn width(self) -> Option<usize> {
        Some(match self {
            Step::Skip(w) => w,
            Step::Bool | Step::Char => 1,
            Step::I16 => 2,
            Step::I32 | Step::F32 | Step::Oid => 4,
            Step::I64 | Step::Mac | Step::F64 => 8,
            Step::TimeTz => 12,
            Step::Uuid | Step::Interval => 16,
            Step::Numeric => 18,
            Step::SkipVar
            | Step::Bytes
            | Step::Bytea
            | Step::Jsonb
            | Step::Packed(_)
            | Step::Array(_) => {
                return None;
            }
        })
    }
}

/// Appends the fixed-width value at the start of `v` (at least as long as
/// the step's width) to `out`.
#[inline(always)]
pub(super) fn fixed(step: Step, v: &[u8], out: &mut Values) -> Result<()> {
    match (step, out) {
        (Step::Bool, Values::Bool(out)) => {
            if v[0] > 1 {
                return Err(corrupt("a boolean byte past 1".into()));
            }
            out.push(v[0]);
        }
        (Step::I16, Values::I16(out)) => out.push(i16::from_le_bytes(le(v))),
        (Step::I32, Values::I32(out)) => out.push(i32::from_le_bytes(le(v))),
        (Step::I64, Values::I64(out)) => out.push(i64::from_le_bytes(le(v))),
        (Step::Mac, Values::I64(out)) => {
            if v[6..8] != [0, 0] {
                return Err(corrupt("a network address past 48 bits".into()));
            }
            out.push(i64::from_le_bytes(le(v)));
        }
        (Step::Char, Values::I64(out)) => out.push(v[0].into()),
        (Step::F64, Values::F64(out)) => out.push(f64::from_le_bytes(le(v))),
        (Step::F32, Values::F32(out)) => out.push(f32::from_le_bytes(le(v))),
        (Step::Oid, Values::I64(out)) => out.push(i64::from(u32::from_le_bytes(le(v)))),
        (Step::Uuid, Values::U128(out)) => out.push(u128::from_be_bytes(le(v))),
        (Step::TimeTz, Values::U128(out)) => {
            out.push(packed::timetz(v).key());
        }
        (Step::Interval, Values::Interval(out)) => out.push(packed::interval(v)),
        (Step::Numeric, Values::Numeric(out)) => out.push(packed::numeric(v)),
        _ => return Err(corrupt("a column of another type".into())),
    }
    Ok(())
}
