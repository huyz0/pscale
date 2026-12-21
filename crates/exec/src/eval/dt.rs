//! Casts between text and `date` or `timestamp`, a batch at a time: the
//! input functions read each selected row's bytes in place, the output
//! functions write straight into the result's byte buffer, so no row
//! allocates. Unselected rows are not read, so they raise nothing.

use std::borrow::Cow;

use super::Val;
use crate::batch::{Column, Sel, Values, offset};
use crate::error::Result;
use crate::scalar::datetime;
use crate::scalar::eval::Env;
use crate::types::{SqlType, TypeKind};

/// A text column read as `to` (`date` or `timestamp`); `None` for other
/// casts.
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
    let (style, now) = (env.date_style, env.now);
    let values = match to.kind {
        TypeKind::Date => {
            let mut v = vec![0i32; n];
            let mut res = Ok(());
            sel.for_each(|i| {
                if res.is_ok() && c.is_valid(i) {
                    match datetime::date_in(c.values.bytes(i), style, now) {
                        Ok(d) => v[i] = d,
                        Err(e) => res = Err(e),
                    }
                }
            });
            res?;
            Values::I32(v)
        }
        TypeKind::Timestamp => {
            let mut v = vec![0i64; n];
            let mut res = Ok(());
            let precision = to.time_precision();
            sel.for_each(|i| {
                if res.is_ok() && c.is_valid(i) {
                    let t = datetime::timestamp_in(c.values.bytes(i), style, now).and_then(|t| {
                        match precision {
                            Some(p) => datetime::round_timestamp(t, p),
                            None => Ok(t),
                        }
                    });
                    match t {
                        Ok(t) => v[i] = t,
                        Err(e) => res = Err(e),
                    }
                }
            });
            res?;
            Values::I64(v)
        }
        _ => return Ok(None),
    };
    Ok(Some(Val::Col(Cow::Owned(Column {
        ty: to,
        values,
        validity: c.validity.clone(),
    }))))
}

/// A `date` or `timestamp` column written as `text` in the session's
/// `DateStyle`; `None` for other casts.
pub(super) fn to_text(
    c: &Column,
    to: SqlType,
    n: usize,
    env: &Env<'_>,
) -> Result<Option<Val<'static>>> {
    if to != SqlType::TEXT {
        return Ok(None);
    }
    let style = env.date_style;
    let mut offsets = Vec::with_capacity(n + 1);
    offsets.push(0u32);
    // Text is UTF-8: the output functions write ASCII into a `String`.
    let mut data = String::with_capacity(n * 20);
    match (&c.values, c.ty.kind) {
        (Values::I32(v), TypeKind::Date) => {
            for (i, &d) in v[..n].iter().enumerate() {
                if c.is_valid(i) {
                    datetime::format_date(d, style, &mut data);
                }
                offsets.push(offset(data.len())?);
            }
        }
        (Values::I64(v), TypeKind::Timestamp) => {
            for (i, &t) in v[..n].iter().enumerate() {
                if c.is_valid(i) {
                    datetime::format_timestamp(t, style, &mut data);
                }
                offsets.push(offset(data.len())?);
            }
        }
        _ => return Ok(None),
    }
    Ok(Some(Val::Col(Cow::Owned(Column {
        ty: SqlType::TEXT,
        values: Values::Bytes {
            offsets,
            data: data.into_bytes(),
        },
        validity: c.validity.clone(),
    }))))
}
