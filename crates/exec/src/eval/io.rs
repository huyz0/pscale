//! Casts between text and the types whose input and output functions a
//! batch runs in bulk: the input functions read each selected row's bytes
//! in place, the output functions write straight into the result's byte
//! buffer, so no row allocates. Unselected rows are not read, so they
//! raise nothing.

mod counted;

use std::borrow::Cow;

use counted::{
    arrays_in, arrays_out, bits_out, json_in, json_out, search_in, search_out, vectors_in,
    vectors_out,
};

use super::{Val, typed};
use crate::batch::{Column, Sel, Values, offset};
use crate::error::Result;
use crate::expr::Expr;
use crate::func::Func;
use crate::scalar::bits;
use crate::scalar::eval::Env;
use crate::scalar::net::Net;
use crate::scalar::{
    bytes, datetime, format_interval, interval, interval_in, mac, money, name, numeric, ops, regs,
    search, text, time, timestamptz,
};
use crate::types::{Datum, SqlType, TimeTz, TypeKind};

/// Whether they are two types of network addresses with a cast between them,
/// `bit` and a number it is cast to, or `money` and a number.
pub(super) fn relates(from: TypeKind, to: TypeKind) -> bool {
    use TypeKind::{Bit, Cidr, Inet, Int4, Int8, Macaddr, Macaddr8, Money, Numeric};
    matches!(
        (from, to),
        (Inet, Cidr)
            | (Cidr, Inet)
            | (Macaddr, Macaddr8)
            | (Macaddr8, Macaddr)
            | (Bit, Int4 | Int8)
            | (Int4 | Int8 | Numeric, Money)
            | (Money, Numeric)
            | (Int4, TypeKind::Char)
            | (TypeKind::Char, Int4)
    )
}

/// `v`, of `from`, as `to`, where they are [related](relates).
pub(super) fn related<'b>(
    v: Val<'b>,
    from: TypeKind,
    to: SqlType,
    n: usize,
    sel: Sel<'_>,
    env: &Env<'_>,
) -> Result<Val<'b>> {
    match Func::casting(from, to.kind) {
        Some(f) => f.kernel(&[v], n, sel, env),
        None => Ok(typed(v, to)),
    }
}

/// Whether [`from_text`] reads `kind`.
pub(super) fn reads_in(kind: TypeKind) -> bool {
    kind.is_integer() || reads(kind)
}

/// Whether [`from_text`] reads `kind` and [`to_text`] writes it.
pub(super) fn reads(kind: TypeKind) -> bool {
    use TypeKind::{Bytea, Date, Float4, Float8, Interval, Time, TimeTz, Timestamp, TimestampTz};
    kind.is_oid()
        || matches!(kind, Bytea | Float4 | Float8 | TypeKind::Uuid)
        || matches!(kind, TypeKind::Bool | TypeKind::Numeric)
        || matches!(
            kind,
            TypeKind::Inet
                | TypeKind::Cidr
                | TypeKind::Macaddr
                | TypeKind::Macaddr8
                | TypeKind::Money
                | TypeKind::Char
                | TypeKind::Vector
                | TypeKind::Tsvector
                | TypeKind::Tsquery
        )
        || matches!(
            kind,
            Date | Interval | Time | TimeTz | Timestamp | TimestampTz
        )
        || matches!(kind, TypeKind::Json | TypeKind::Jsonb | TypeKind::JsonPath)
        || matches!(kind, TypeKind::Bit | TypeKind::Varbit)
        || kind.is_array()
        || kind == TypeKind::Record
}

/// Whether [`from_text`] or [`to_text`] casts between these kinds of JSON.
pub(super) fn is_json_cast(from: TypeKind, to: TypeKind) -> bool {
    use TypeKind::{Json, Jsonb};
    matches!((from, to), (Json, Jsonb) | (Jsonb, Json))
}

/// `v`, of `from`, as the `bit`, `bit varying` or `vector` that the cast `e` makes it;
/// `None` where that is made row by row.
pub(super) fn to_bits<'b>(
    v: Val<'b>,
    from: TypeKind,
    e: &Expr,
    to: SqlType,
    n: usize,
    sel: Sel<'_>,
    env: &Env<'_>,
) -> Result<Option<Val<'b>>> {
    let typmod = Val::Const(Datum::Int4(to.typmod), SqlType::of(TypeKind::Int4));
    let explicit = Datum::Bool(matches!(e, Expr::Cast { .. }));
    let explicit = Val::Const(explicit, SqlType::BOOL);
    if let Some(f) = Func::casting(from, to.kind) {
        let args = [v, typmod, explicit];
        return f.kernel(&args[..f.args().len()], n, sel, env).map(Some);
    }
    let v = if from.is_string() {
        let Val::Col(c) = &v else {
            return Ok(None);
        };
        match from_text(c, SqlType::of(to.kind), n, sel, env)? {
            Some(read) => read,
            None => return Ok(None),
        }
    } else {
        typed(v, SqlType::of(to.kind))
    };
    match Func::lengthening(to.kind) {
        Some(f) if to.has_length() => f.kernel(&[v, typmod, explicit], n, sel, env).map(Some),
        _ => Ok(Some(typed(v, to))),
    }
}

/// A column of text or `json` read as `to`; `None` for other casts.
pub(super) fn from_text(
    c: &Column,
    to: SqlType,
    n: usize,
    sel: Sel<'_>,
    env: &Env<'_>,
) -> Result<Option<Val<'static>>> {
    use TypeKind::{Json, Name, Text, Varchar};
    if !matches!(c.ty.kind, Text | Varchar | Name | Json) {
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
        TypeKind::Int2 => Values::I16(read(c, n, sel, |b| Ok(int_in(b, to.kind)? as i16))?),
        TypeKind::Int4 => Values::I32(read(c, n, sel, |b| Ok(int_in(b, to.kind)? as i32))?),
        TypeKind::Int8 => Values::I64(read(c, n, sel, |b| int_in(b, to.kind))?),
        k if k.is_oid() => Values::I64(read(c, n, sel, |b| {
            Ok(regs::read(k, &utf8(b), &style.names)?.into())
        })?),
        TypeKind::Bool => {
            Values::Bool(read(c, n, sel, |b| Ok(text::parse_bool(&utf8(b))?.into()))?)
        }
        TypeKind::Numeric => {
            let sized = to.precision_scale();
            Values::Numeric(read(c, n, sel, |b| {
                let v = match numeric::plain(b) {
                    Some(v) => v,
                    None => numeric::parse(&utf8(b))?,
                };
                sized.map_or(Ok(v), |(p, s)| numeric::apply_typmod(v, p, s))
            })?)
        }
        TypeKind::Uuid => Values::U128(read(c, n, sel, |b| {
            bytes::parse_uuid(&utf8(b)).map(u128::from_be_bytes)
        })?),
        TypeKind::Json | TypeKind::Jsonb | TypeKind::JsonPath => {
            return json_in(c, to, n, sel, env).map(Some);
        }
        TypeKind::Bytea => read_bytes(c, n, sel, bytes::parse_bytea)?,
        TypeKind::Bit | TypeKind::Varbit => read_bytes(c, n, sel, bits::parse)?,
        TypeKind::Vector => return vectors_in(c, to, n, sel, env).map(Some),
        k if search::is(k) => return search_in(c, k, n, sel, env).map(Some),
        TypeKind::Inet | TypeKind::Cidr => read_bytes(c, n, sel, |s, out| {
            Net::parse(s, to.kind).map(|net| net.pack(out))
        })?,
        TypeKind::Macaddr => {
            Values::I64(read(c, n, sel, |b| mac::parse(&utf8(b)).map(|v| v as i64))?)
        }
        TypeKind::Macaddr8 => Values::I64(read(c, n, sel, |b| {
            mac::parse8(&utf8(b)).map(mac::wide_key)
        })?),
        TypeKind::Money => Values::I64(read(c, n, sel, money::parse)?),
        TypeKind::Char => Values::I64(read(c, n, sel, |b| Ok(name::parse_char(b).into()))?),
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

/// An integer of the type `k`.
#[inline]
fn int_in(b: &[u8], k: TypeKind) -> Result<i64> {
    match text::plain_int(b) {
        Some(v) if ops::int_fits(k, v) => Ok(v),
        _ => text::parse_int(&utf8(b), k),
    }
}

/// Text values are UTF-8, so this borrows.
fn utf8(b: &[u8]) -> Cow<'_, str> {
    // Much less for a short text than the other needs.
    std::str::from_utf8(b).map_or_else(|_| String::from_utf8_lossy(b), Cow::Borrowed)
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

/// Values read from text by `f`, which appends each one's bytes.
fn read_bytes(
    c: &Column,
    n: usize,
    sel: Sel<'_>,
    f: impl Fn(&str, &mut Vec<u8>) -> Result<()>,
) -> Result<Values> {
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
            res = f(&utf8(c.values.bytes(i)), &mut data)
                .and_then(|()| offset(data.len()))
                .map(|end| offsets[i + 1] = end);
            next = i + 1;
        }
    });
    res?;
    offsets[next + 1..].fill(data.len() as u32);
    Ok(Values::Bytes { offsets, data })
}

/// A column written as `text` in the session's output style, every row of
/// it but those of an array, JSON, bits, a vector or a search not in `sel`, which have no value; `None` for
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
    if matches!(
        c.ty.kind,
        TypeKind::Json | TypeKind::Jsonb | TypeKind::JsonPath
    ) {
        return json_out(c, to, n, sel, env).map(Some);
    }
    if c.ty.kind.is_array() || c.ty.kind == TypeKind::Record {
        return arrays_out(c, n, sel, env).map(Some);
    }
    if matches!(c.ty.kind, TypeKind::Bit | TypeKind::Varbit) {
        return bits_out(c, to, n, sel, env).map(Some);
    }
    if c.ty.kind == TypeKind::Vector {
        return vectors_out(c, to, n, sel, env).map(Some);
    }
    if search::is(c.ty.kind) {
        return search_out(c, to, n, sel, env).map(Some);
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
        (Values::Numeric(v), _) => write(c, n, 12, |i, out| v[i].push_to(out)),
        (Values::Bool(v), _) => write(c, n, 5, |i, out| {
            out.push_str(if v[i] != 0 { "true" } else { "false" });
        }),
        (Values::U128(v), _) => write(c, n, 36, |i, out| {
            bytes::format_uuid(v[i].to_be_bytes(), out);
        }),
        (
            Values::I64(v),
            k @ (TypeKind::Macaddr | TypeKind::Macaddr8 | TypeKind::Money | TypeKind::Char),
        ) => write(c, n, 23, |i, out| ops::word_out(k, v[i], style, out)),
        (Values::I64(v), k) if k.is_oid() => {
            write(c, n, 16, |i, out| ops::word_out(k, v[i], style, out))
        }
        (Values::Bytes { .. }, TypeKind::Inet | TypeKind::Cidr) => write(c, n, 18, |i, out| {
            Net::of(c.values.bytes(i)).write(true, out)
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
