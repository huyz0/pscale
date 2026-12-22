//! Functions of `json` and `jsonb` that take an array of texts: a path to
//! a value in a document, or keys.

use super::call::{Arg, Cx, Sink, array};
use crate::error::Result;
use crate::scalar::json::get;
use crate::types::array::ArrayRef;
use crate::types::jsonb::{Item, JsonbRef};

/// The document and the path; `None` for a path with a null in it, which
/// leads nowhere.
fn parts<'a>(args: &[Arg<'a>]) -> Option<(&'a [u8], ArrayRef<'a>)> {
    let path = array(args[1]);
    let whole = (0..path.len()).all(|i| !path.is_null(i));
    Some((args[0]?, whole.then_some(path)?))
}

pub(super) fn json_path(_: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    parts(args).map_or(Ok(false), |(j, path)| get::json(j, &path, out.out))
}

pub(super) fn json_path_text(_: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    parts(args).map_or(Ok(false), |(j, path)| get::json_text(j, &path, out.out))
}

pub(super) fn jsonb_path(_: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    let Some((j, path)) = parts(args) else {
        return Ok(false);
    };
    match path.len() {
        0 => out.give(j),
        _ => get::give(get::at(JsonbRef::of(j), &path), out.out),
    }
}

pub(super) fn jsonb_path_text(
    _: &Cx<'_>,
    args: &[Arg<'_>],
    out: &mut Sink<'_, '_>,
) -> Result<bool> {
    let Some((j, path)) = parts(args) else {
        return Ok(false);
    };
    let of = JsonbRef::of(j);
    let whole = || of.scalar().unwrap_or(Item::nested(j));
    get::give_text(
        match path.len() {
            0 => Some(whole()),
            _ => get::at(of, &path),
        },
        out.out,
    )
}

/// `jsonb ?| text[]`.
pub(super) fn exists_any(_: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    let (of, keys) = keys(args);
    out.bool((0..keys.len()).any(|i| keys.item(i).is_some_and(|k| of.has(k))))
}

/// `jsonb ?& text[]`; a null among the keys is no key.
pub(super) fn exists_all(_: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    let (of, keys) = keys(args);
    out.bool((0..keys.len()).all(|i| keys.item(i).is_none_or(|k| of.has(k))))
}

fn keys<'a>(args: &[Arg<'a>]) -> (JsonbRef<'a>, ArrayRef<'a>) {
    (JsonbRef::of(args[0].expect("not null")), array(args[1]))
}
