//! `unnest` and `generate_subscripts`.

use std::ops::Range;

use super::series::Ints;
use super::{Args, Gen};
use crate::arrays::push_packed;
use crate::batch::{Bitmap, Column, Values, offset, push_default};
use crate::error::Result;
use crate::types::array::ArrayRef;
use crate::types::packed::width;
use crate::types::{Datum, SqlType, TypeKind};

/// The columns of `_pg_expandarray`.
pub(super) static NUMBERED: [(&str, SqlType); 2] = [
    ("x", SqlType::of(TypeKind::Int2)),
    ("n", SqlType::of(TypeKind::Int4)),
];

/// Marks the values just appended to `out` as valid.
pub(crate) fn valid(out: &mut Column) {
    let n = out.len();
    if let Some(bits) = &mut out.validity {
        bits.extend_set(n);
    }
}

/// Appends the elements `range` of `a`, in the order they are stored.
pub(super) fn extend(out: &mut Column, a: &ArrayRef<'_>, range: Range<usize>) -> Result<()> {
    let before = out.len();
    let kind = a.element();
    let nulls = a.has_nulls();
    macro_rules! fixed {
        ($v:expr, $t:ty) => {{
            const W: usize = std::mem::size_of::<$t>();
            let from = &a.fixed::<W>()[range.clone()];
            $v.extend(from.iter().map(|b| <$t>::from_le_bytes(*b)))
        }};
    }
    match &mut out.values {
        Values::I16(v) => fixed!(v, i16),
        Values::I32(v) => fixed!(v, i32),
        Values::I64(v) if width(kind) == Some(8) => fixed!(v, i64),
        Values::F32(v) => fixed!(v, f32),
        Values::F64(v) => fixed!(v, f64),
        Values::Bytes { offsets, data } => {
            offsets.reserve(range.len());
            for i in range.clone() {
                data.extend_from_slice(a.raw(i));
                offsets.push(offset(data.len())?);
            }
        }
        values => {
            for i in range.clone() {
                match a.item(i) {
                    Some(b) => push_packed(values, kind, b),
                    None => push_default(values)?,
                }
            }
        }
    }
    if nulls {
        let bits = (out.validity).get_or_insert_with(|| Bitmap::all_set(before));
        range.for_each(|i| bits.push(!a.is_null(i)));
    } else {
        valid(out);
    }
    Ok(())
}

/// The subscripts of one dimension, backwards if the third argument says so.
pub(super) fn subscripts(args: Args<'_>) -> Gen {
    let array = ArrayRef::of(args.columns[0].values.bytes(args.row));
    let dim = match args.get(1) {
        Datum::Int4(d) if d > 0 => array.dim(d as usize - 1),
        _ => None,
    };
    let Some(dim) = dim else {
        return Gen::Done;
    };
    let (first, last) = (i64::from(dim.lower), i64::from(dim.upper()));
    let back = args.columns.len() == 3 && args.get(2) == Datum::Bool(true);
    let ends = if back {
        (last, first, -1)
    } else {
        (first, last, 1)
    };
    Ints::of(ends.0, ends.1, ends.2).map_or(Gen::Done, Gen::Ints)
}
