//! Casts between text and the types whose input and output functions a
//! batch runs in bulk: the input functions read each selected row's bytes
//! in place, the output functions write straight into the result's byte
//! buffer, so no row allocates. Unselected rows are not read, so they
//! raise nothing.

use std::borrow::Cow;

use super::Val;
use crate::batch::{Column, Sel, Values, offset};
use crate::error::Result;
use crate::scalar::eval::Env;
use crate::scalar::{bytes, datetime, text};
use crate::types::{SqlType, TypeKind};

/// Whether [`from_text`] reads `kind` and [`to_text`] writes it.
pub(super) fn reads(kind: TypeKind) -> bool {
    use TypeKind::{Bytea, Date, Float4, Float8, Timestamp, Uuid};
    matches!(kind, Bytea | Date | Timestamp | Float4 | Float8 | Uuid)
}

/// A text column read as `to`; `None` for other casts.
pub(super) fn from_text(
    c: &Column,
    to: SqlType,
    n: usize,
    sel: Sel<'_>,
    env: &Env<'_>,
) -> Result<Option<Val<'static>>> {
    if !c.ty.kind.is_string() || matches!(c.ty.kind, TypeKind::Bpchar) {
        return Ok(None);
    }
    let (style, now) = (env.style.date, env.now);
    let values = match to.kind {
        TypeKind::Date => Values::I32(read(c, n, sel, |b| datetime::date_in(b, style, now))?),
        TypeKind::Timestamp => {
            let precision = to.time_precision();
            Values::I64(read(c, n, sel, |b| {
                let t = datetime::timestamp_in(b, style, now)?;
                match precision {
                    Some(p) => datetime::round_timestamp(t, p),
                    None => Ok(t),
                }
            })?)
        }
        TypeKind::Float4 => Values::F32(read(c, n, sel, |b| text::parse_float4(&utf8(b)))?),
        TypeKind::Float8 => Values::F64(read(c, n, sel, |b| text::parse_float8(&utf8(b)))?),
        TypeKind::Uuid => Values::U128(read(c, n, sel, |b| {
            bytes::parse_uuid(&utf8(b)).map(u128::from_be_bytes)
        })?),
        TypeKind::Bytea => read_bytea(c, n, sel)?,
        _ => return Ok(None),
    };
    Ok(Some(Val::Col(Cow::Owned(Column {
        ty: to,
        values,
        validity: c.validity.clone(),
        charge: None,
    }))))
}

/// Text values are UTF-8, so this borrows.
fn utf8(b: &[u8]) -> Cow<'_, str> {
    String::from_utf8_lossy(b)
}

/// `f` of each selected row's bytes; the first error stops the batch.
fn read<T: Clone + Default>(
    c: &Column,
    n: usize,
    sel: Sel<'_>,
    f: impl Fn(&[u8]) -> Result<T>,
) -> Result<Vec<T>> {
    let mut out = vec![T::default(); n];
    let mut res = Ok(());
    sel.for_each(|i| {
        if res.is_ok() && c.is_valid(i) {
            match f(c.values.bytes(i)) {
                Ok(v) => out[i] = v,
                Err(e) => res = Err(e),
            }
        }
    });
    res.map(|()| out)
}

/// `bytea` read from text, which is never shorter than it.
fn read_bytea(c: &Column, n: usize, sel: Sel<'_>) -> Result<Values> {
    let len = match &c.values {
        Values::Bytes { data, .. } => data.len(),
        _ => 0,
    };
    let mut offsets = vec![0u32; n + 1];
    let mut data = Vec::with_capacity(len);
    let (mut next, mut res) = (0, Ok(()));
    sel.for_each(|i| {
        if res.is_ok() && c.is_valid(i) {
            // Rows skipped since the last one read are empty.
            offsets[next + 1..=i].fill(data.len() as u32);
            res = bytes::parse_bytea(&utf8(c.values.bytes(i)), &mut data)
                .and_then(|()| offset(data.len()))
                .map(|end| offsets[i + 1] = end);
            next = i + 1;
        }
    });
    res?;
    offsets[next + 1..].fill(data.len() as u32);
    Ok(Values::Bytes { offsets, data })
}

/// A column written as `text` in the session's output style; `None` for
/// other casts.
pub(super) fn to_text(
    c: &Column,
    to: SqlType,
    n: usize,
    env: &Env<'_>,
) -> Result<Option<Val<'static>>> {
    if to != SqlType::TEXT {
        return Ok(None);
    }
    let style = env.style;
    let digits = style.float_digits;
    let values = match (&c.values, c.ty.kind) {
        (Values::I32(v), TypeKind::Date) => write(c, n, 12, |i, out| {
            datetime::format_date(v[i], style.date, out);
        }),
        (Values::I64(v), TypeKind::Timestamp) => write(c, n, 28, |i, out| {
            datetime::format_timestamp(v[i], style.date, out);
        }),
        (Values::F32(v), _) => write(c, n, 14, |i, out| text::format_float4(v[i], digits, out)),
        (Values::F64(v), _) => write(c, n, 22, |i, out| text::format_float8(v[i], digits, out)),
        (Values::U128(v), _) => write(c, n, 36, |i, out| {
            bytes::format_uuid(v[i].to_be_bytes(), out);
        }),
        (Values::Bytes { data, .. }, TypeKind::Bytea) => {
            let per_row = 2 + (2 * data.len()).div_ceil(n.max(1));
            write(c, n, per_row, |i, out| {
                bytes::format_bytea(c.values.bytes(i), style.bytea, out);
            })
        }
        _ => return Ok(None),
    }?;
    Ok(Some(Val::Col(Cow::Owned(Column {
        ty: SqlType::TEXT,
        values,
        validity: c.validity.clone(),
        charge: None,
    }))))
}

/// The text `f` appends for each non-null row, `per_row` bytes expected.
fn write(c: &Column, n: usize, per_row: usize, f: impl Fn(usize, &mut String)) -> Result<Values> {
    let mut offsets = Vec::with_capacity(n + 1);
    offsets.push(0u32);
    // Text is UTF-8: the output functions write into a `String`.
    let mut data = String::with_capacity(n * per_row);
    for i in 0..n {
        if c.is_valid(i) {
            f(i, &mut data);
        }
        offsets.push(offset(data.len())?);
    }
    Ok(Values::Bytes {
        offsets,
        data: data.into_bytes(),
    })
}
