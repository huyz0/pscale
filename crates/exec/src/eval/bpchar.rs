//! Casts to and from `char(n)`, a batch at a time: text cut or padded to
//! its length in one buffer whose size is known, and reserved, first.

use std::borrow::Cow;

use super::room::Room;
use super::{Val, add_up};
use crate::batch::{Column, Sel, Values, offset};
use crate::error::Result;
use crate::memory::MemoryBudget;
use crate::scalar::ops::{char_cut, length_excess};
use crate::types::{SqlType, TypeKind, bpchar_trim};

/// The characters of UTF-8 `b`.
fn chars(b: &[u8]) -> usize {
    b.iter().filter(|&&c| c & 0xC0 != 0x80).count()
}

/// A string column to `char(n)`: `CAST` cuts after `n` characters, an
/// assignment (`assign`) raises `22001` where a selected row has a
/// non-space past them; shorter values are padded. Unselected rows are
/// left empty. `None` for other casts.
pub(super) fn to_bpchar(
    c: &Column,
    to: SqlType,
    assign: bool,
    n: usize,
    sel: Sel<'_>,
    budget: Option<&MemoryBudget>,
) -> Result<Option<Val<'static>>> {
    if !c.ty.kind.is_string() || to.kind != TypeKind::Bpchar {
        return Ok(None);
    }
    let Some(max) = to.max_chars() else {
        return Ok(Some(column(to, c.values.clone(), c, None)));
    };
    let width = usize::try_from(max).unwrap_or(0);
    // Each row's length first, then the ends they add up to.
    let mut offsets = vec![0u32; n + 1];
    let mut total = 0usize;
    let mut res = Ok(());
    sel.for_each(|i| {
        if res.is_err() || !c.is_valid(i) {
            return;
        }
        let b = c.values.bytes(i);
        let cut = if assign {
            length_excess(b, to)
        } else {
            Ok(char_cut(b, max))
        };
        let len = match cut {
            Ok(Some(cut)) => cut,
            Ok(None) => b.len() + width.saturating_sub(chars(b)),
            Err(e) => return res = Err(e),
        };
        total += len;
        match offset(total) {
            Ok(_) => offsets[i + 1] = len as u32,
            Err(e) => res = Err(e),
        }
    });
    res?;
    add_up(&mut offsets);
    let mut room = Room::new(budget);
    room.fit(total)?;
    let mut data = vec![b' '; total];
    for i in 0..n {
        let to = &mut data[offsets[i] as usize..offsets[i + 1] as usize];
        // A row cut is as long as what is kept of it.
        let b = c.values.bytes(i);
        let kept = b.len().min(to.len());
        to[..kept].copy_from_slice(&b[..kept]);
    }
    let values = Values::Bytes { offsets, data };
    Ok(Some(column(to, values, c, Some(room))))
}

/// A `char(n)` column as `text` or as `varchar` of any length: without its
/// padding. `None` for other casts.
pub(super) fn from_bpchar(c: &Column, to: SqlType, n: usize) -> Result<Option<Val<'static>>> {
    let (Values::Bytes { data: src, .. }, TypeKind::Bpchar) = (&c.values, c.ty.kind) else {
        return Ok(None);
    };
    if to.max_chars().is_some() || to.kind == TypeKind::Name {
        return Ok(None);
    }
    let mut offsets = Vec::with_capacity(n + 1);
    offsets.push(0u32);
    let mut data = Vec::with_capacity(src.len());
    for i in 0..n {
        data.extend_from_slice(bpchar_trim(c.values.bytes(i)));
        offsets.push(offset(data.len())?);
    }
    Ok(Some(column(to, Values::Bytes { offsets, data }, c, None)))
}

/// `values` as a column with `c`'s nulls.
fn column(ty: SqlType, values: Values, c: &Column, room: Option<Room<'_>>) -> Val<'static> {
    Val::Col(Cow::Owned(Column {
        ty,
        values,
        validity: c.validity.clone(),
        charge: room.and_then(Room::charge),
    }))
}
