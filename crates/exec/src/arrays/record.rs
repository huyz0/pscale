//! `ROW(..)`, a field of a record, and whether all of its fields are null.

use super::call::{Arg, Cx, Sink};
use crate::error::{ExecError, Result, SqlState};
use crate::scalar::json::make::Maker;
use crate::types::TypeKind;
use crate::types::record::{RecordRef, Shape};

pub(super) fn build(shape: &Shape, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    shape.write(args, |b| out.out.put(b))?;
    Ok(true)
}

/// Field `i`, which is of kind `kind`.
pub(super) fn field(
    i: usize,
    kind: TypeKind,
    args: &[Arg<'_>],
    out: &mut Sink<'_, '_>,
) -> Result<bool> {
    let r = RecordRef::of(args[0].expect("not null"));
    if i >= r.len() || r.kind(i) != kind {
        let message = "a record has another type than was said";
        return Err(ExecError::new(SqlState::DataCorrupted, message));
    }
    r.item(i).map_or(Ok(false), |b| out.give(b))
}

/// `r IS NULL`: whether every field is null; if not `nulls`, `r IS NOT NULL`: whether none is.
pub(super) fn all_are(nulls: bool, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    out.bool(match args[0] {
        None => nulls,
        Some(b) => RecordRef::of(b).items().all(|(_, v)| v.is_none() == nulls),
    })
}

/// `row_to_json`, its second argument saying whether each field has a line.
pub(super) fn to_json(cx: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    let lines = args.get(1).copied().flatten().is_some_and(|b| b[0] != 0);
    let mut make = Maker {
        style: cx.env.style,
        budget: cx.env.budget,
        text: out.text,
    };
    let r = RecordRef::of(args[0].expect("not null"));
    make.record(&r, lines, out.out)?;
    Ok(true)
}
