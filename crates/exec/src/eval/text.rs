//! Strings by the column: `varchar(n)` and the text of integers.

use std::borrow::Cow;

use super::Val;
use crate::batch::{Column, Sel, Values};
use crate::error::Result;
use crate::scalar::ops::{char_cut, length_excess};
use crate::scalar::text::push_int;
use crate::types::{SqlType, TypeKind};

/// A `text` or `varchar` column to `varchar(n)`: `CAST` cuts after `n`
/// characters; an assignment (`assign`) raises `22001` instead where a
/// selected row has a non-space past them. `None` for other inputs.
pub(super) fn to_varchar(
    c: &Column,
    to: SqlType,
    assign: bool,
    n: usize,
    sel: Sel<'_>,
) -> Result<Option<Val<'static>>> {
    if !matches!(
        c.ty.kind,
        TypeKind::Text | TypeKind::Varchar | TypeKind::Name
    ) {
        return Ok(None);
    }
    // How much of a value is left, if not all.
    let cut = |b: &[u8]| match to.max_chars() {
        Some(max) => char_cut(b, max),
        None => Some(crate::scalar::name::cut(b)).filter(|n| *n < b.len()),
    };
    let Values::Bytes { data: src, .. } = &c.values else {
        return Ok(None);
    };
    let mut clip = false;
    let mut res = Ok(());
    sel.for_each(|i| {
        if res.is_ok() && c.is_valid(i) {
            let b = c.values.bytes(i);
            match if assign && to.kind != TypeKind::Name {
                length_excess(b, to)
            } else {
                Ok(cut(b))
            } {
                Ok(cut) => clip |= cut.is_some(),
                Err(e) => res = Err(e),
            }
        }
    });
    res?;
    let values = if clip {
        // The assignment's cut, where it passed, is the cast's.
        let mut offsets = Vec::with_capacity(n + 1);
        offsets.push(0u32);
        let mut data = Vec::with_capacity(src.len());
        for i in 0..n {
            let b = c.values.bytes(i);
            data.extend_from_slice(&b[..cut(b).unwrap_or(b.len())]);
            offsets.push(crate::batch::offset(data.len())?);
        }
        Values::Bytes { offsets, data }
    } else {
        c.values.clone()
    };
    Ok(Some(Val::Col(Cow::Owned(Column {
        ty: to,
        values,
        validity: c.validity.clone(),
        charge: None,
    }))))
}

/// An integer or `oid` column cast to `text`: digits written straight into the
/// result's byte buffer, no allocation per row. `None` for other kinds.
pub(super) fn int_to_text(c: &Column, n: usize) -> Result<Option<Val<'static>>> {
    if !c.ty.kind.is_integer()
        && !matches!(c.ty.kind, TypeKind::Oid | TypeKind::Xid | TypeKind::Cid)
    {
        return Ok(None); // dates and timestamps share the integer layouts
    }
    let values = match &c.values {
        Values::I16(v) => ints_to_bytes(&v[..n], c)?,
        Values::I32(v) => ints_to_bytes(&v[..n], c)?,
        Values::I64(v) => ints_to_bytes(&v[..n], c)?,
        _ => return Ok(None),
    };
    Ok(Some(Val::Col(Cow::Owned(Column {
        ty: SqlType::TEXT,
        values,
        validity: c.validity.clone(),
        charge: None,
    }))))
}

fn ints_to_bytes<T: Copy + Into<i64>>(v: &[T], c: &Column) -> Result<Values> {
    let mut offsets = Vec::with_capacity(v.len() + 1);
    offsets.push(0u32);
    let mut data = Vec::with_capacity(v.len() * 8);
    for (i, &x) in v.iter().enumerate() {
        if c.is_valid(i) {
            push_int(&mut data, x.into());
        }
        offsets.push(crate::batch::offset(data.len())?);
    }
    Ok(Values::Bytes { offsets, data })
}
