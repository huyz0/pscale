//! Casts between text and the types whose input and output functions a
//! batch runs in bulk: the input functions read each selected row's bytes
//! in place, the output functions write straight into the result's byte
//! buffer, so no row allocates. Unselected rows are not read, so they
//! raise nothing.

use std::borrow::Cow;

use super::Val;
use crate::batch::{Column, Sel, Values, offset};
use crate::error::Result;
use crate::func::kernel::write_rows;
use crate::scalar::array::{Input, Printer};
use crate::scalar::eval::Env;
use crate::scalar::{
    bytes, datetime, format_interval, interval, interval_in, json, text, time, timestamptz,
};
use crate::types::array::ArrayRef;
use crate::types::jsonb::{Builder, JsonbRef};
use crate::types::{SqlType, TimeTz, TypeKind};

/// Whether [`from_text`] reads `kind` and [`to_text`] writes it.
pub(super) fn reads(kind: TypeKind) -> bool {
    use TypeKind::{Bytea, Date, Float4, Float8, Interval, Time, TimeTz, Timestamp, TimestampTz};
    matches!(kind, Bytea | Float4 | Float8 | TypeKind::Uuid)
        || matches!(
            kind,
            Date | Interval | Time | TimeTz | Timestamp | TimestampTz
        )
        || matches!(kind, TypeKind::Json | TypeKind::Jsonb)
        || kind.is_array()
}

/// Whether [`from_text`] or [`to_text`] casts between these kinds of JSON.
pub(super) fn is_json_cast(from: TypeKind, to: TypeKind) -> bool {
    use TypeKind::{Json, Jsonb};
    matches!((from, to), (Json, Jsonb) | (Jsonb, Json))
}

/// A column of text or `json` read as `to`; `None` for other casts.
pub(super) fn from_text(
    c: &Column,
    to: SqlType,
    n: usize,
    sel: Sel<'_>,
    env: &Env<'_>,
) -> Result<Option<Val<'static>>> {
    use TypeKind::{Json, Text, Varchar};
    if !matches!(c.ty.kind, Text | Varchar | Json) {
        return Ok(None);
    }
    let (style, now) = (env.style, env.now);
    let precision = to.time_precision();
    let values = match to.kind {
        TypeKind::Date => Values::I32(read(c, n, sel, |b| datetime::date_in(b, style, now))?),
        TypeKind::Timestamp => Values::I64(read(c, n, sel, |b| {
            round(datetime::timestamp_in(b, style, now)?, precision)
        })?),
        TypeKind::TimestampTz => Values::I64(read(c, n, sel, |b| {
            round(timestamptz::timestamptz_in(b, style, now)?, precision)
        })?),
        TypeKind::Time => Values::I64(read(c, n, sel, |b| {
            let t = time::time_in(b, style, now)?;
            Ok(precision.map_or(t, |p| time::round_time(t, p)))
        })?),
        TypeKind::TimeTz => Values::U128(read(c, n, sel, |b| {
            let mut t = time::timetz_in(b, style, now)?;
            if let Some(p) = precision {
                t.micros = time::round_time(t.micros, p);
            }
            Ok(t.key())
        })?),
        TypeKind::Interval => Values::Interval(read(c, n, sel, |b| {
            interval::round(interval_in(b, -1, style)?, to.typmod)
        })?),
        TypeKind::Float4 => Values::F32(read(c, n, sel, |b| text::parse_float4(&utf8(b)))?),
        TypeKind::Float8 => Values::F64(read(c, n, sel, |b| text::parse_float8(&utf8(b)))?),
        TypeKind::Uuid => Values::U128(read(c, n, sel, |b| {
            bytes::parse_uuid(&utf8(b)).map(u128::from_be_bytes)
        })?),
        TypeKind::Bytea => read_bytea(c, n, sel)?,
        TypeKind::Json | TypeKind::Jsonb => return json_in(c, to, n, sel, env).map(Some),
        TypeKind::Array(_) => return arrays_in(c, to, n, sel, env),
        _ => return Ok(None),
    };
    Ok(Some(Val::Col(Cow::Owned(Column {
        ty: to,
        values,
        validity: c.validity.clone(),
        charge: None,
    }))))
}

/// A timestamp to a precision.
fn round(t: i64, precision: Option<i32>) -> Result<i64> {
    match precision {
        Some(p) => datetime::round_timestamp(t, p),
        None => Ok(t),
    }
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

/// Array literals read as the type `to`; `None` if it gives its elements a
/// length, which are read first and cut then.
fn arrays_in(
    c: &Column,
    to: SqlType,
    n: usize,
    sel: Sel<'_>,
    env: &Env<'_>,
) -> Result<Option<Val<'static>>> {
    let Some(element) = to.element().filter(|e| !e.has_length()) else {
        return Ok(None);
    };
    let mut input = Input::new(element, env);
    let (offsets, out) = write_rows(n, sel, env.budget, |i, out| {
        if !c.is_valid(i) {
            return Ok(());
        }
        let literal = c.values.bytes(i);
        input.read(literal, out.spare(literal.len())?)
    })?;
    Ok(Some(out.column(to, offsets, c.validity.clone())))
}

/// Arrays written as `text`.
fn arrays_out(c: &Column, n: usize, sel: Sel<'_>, env: &Env<'_>) -> Result<Val<'static>> {
    let (mut text, mut printer) = (String::new(), Printer::new(env.budget));
    let (offsets, out) = write_rows(n, sel, env.budget, |i, out| {
        if !c.is_valid(i) {
            return Ok(());
        }
        text.clear();
        printer.print(&ArrayRef::of(c.values.bytes(i)), env.style, &mut text)?;
        out.put(text.as_bytes())
    })?;
    Ok(out.column(SqlType::TEXT, offsets, c.validity.clone()))
}

/// JSON texts read as `json` or `jsonb`.
fn json_in(c: &Column, to: SqlType, n: usize, sel: Sel<'_>, env: &Env<'_>) -> Result<Val<'static>> {
    let mut builder = Builder::new(env.budget);
    let (offsets, out) = write_rows(n, sel, env.budget, |i, out| {
        if !c.is_valid(i) {
            return Ok(());
        }
        let text = c.values.bytes(i);
        if to.kind == TypeKind::Json {
            json::check(text)?;
            return out.put(text);
        }
        json::to_jsonb(text, &mut builder)?;
        builder.finish(out)
    })?;
    Ok(out.column(to, offsets, c.validity.clone()))
}

/// `json` or `jsonb` written as `to`.
fn json_out(
    c: &Column,
    to: SqlType,
    n: usize,
    sel: Sel<'_>,
    env: &Env<'_>,
) -> Result<Val<'static>> {
    let (offsets, out) = write_rows(n, sel, env.budget, |i, out| {
        let b = c.values.bytes(i);
        match c.ty.kind {
            _ if !c.is_valid(i) => Ok(()),
            TypeKind::Json => out.put(b),
            _ => json::print(JsonbRef::of(b), false, out),
        }
    })?;
    Ok(out.column(to, offsets, c.validity.clone()))
}

/// A column written as `text` in the session's output style, every row of
/// it but those of an array or JSON not in `sel`, which have no value; `None` for
/// other casts.
pub(super) fn to_text(
    c: &Column,
    to: SqlType,
    n: usize,
    sel: Sel<'_>,
    env: &Env<'_>,
) -> Result<Option<Val<'static>>> {
    if to != SqlType::TEXT && to != SqlType::JSON {
        return Ok(None);
    }
    if matches!(c.ty.kind, TypeKind::Json | TypeKind::Jsonb) {
        return json_out(c, to, n, sel, env).map(Some);
    }
    if c.ty.kind.is_array() {
        return arrays_out(c, n, sel, env).map(Some);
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
        (Values::I64(v), TypeKind::TimestampTz) => write(c, n, 32, |i, out| {
            timestamptz::format_timestamptz(v[i], style, out);
        }),
        (Values::I64(v), TypeKind::Time) => write(c, n, 16, |i, out| time::format_time(v[i], out)),
        (Values::U128(v), TypeKind::TimeTz) => write(c, n, 20, |i, out| {
            time::format_timetz(TimeTz::from_key(v[i]), out);
        }),
        (Values::Interval(v), _) => write(c, n, 24, |i, out| {
            format_interval(v[i], style.interval, out);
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
