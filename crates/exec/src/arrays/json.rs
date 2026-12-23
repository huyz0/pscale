//! Functions of `json` and `jsonb` that take an array of texts: a path to
//! a value in a document, or keys.

use super::call::{Arg, Cx, Sink, array};
use crate::error::{ExecError, Result, SqlState};
use crate::func::kernel::Out;
use crate::scalar::json::{get, print_string};
use crate::types::array::ArrayRef;
use crate::types::jsonb::{Edit, Item, JsonbRef, assign, delete_keys, edit, object};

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
    get::give_text(
        match path.len() {
            0 => Some(Item::whole(j)),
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

/// `jsonb - text[]`; a null among the keys is no key.
pub(super) fn delete(_: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    let keys = array(args[1]);
    if keys.ndim() > 1 {
        return Err(subscripts("wrong number of array subscripts"));
    }
    let keys = (0..keys.len()).filter_map(|i| keys.item(i));
    delete_keys(args[0].expect("not null"), keys, out.out).map(|()| true)
}

#[cold]
fn subscripts(message: &str) -> ExecError {
    ExecError::new(SqlState::ArraySubscriptError, message)
}

/// `jsonb #- text[]`.
pub(super) fn delete_path(_: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    change(args, Edit::Delete, out.out)
}

/// Changes the first argument where the second leads.
fn change(args: &[Arg<'_>], how: Edit<'_>, out: &mut Out<'_>) -> Result<bool> {
    let doc = args[0].expect("not null");
    edit(doc, &array(args[1]), how, out).map(|()| true)
}

fn flag(a: Arg<'_>) -> bool {
    a.is_some_and(|b| b[0] != 0)
}

pub(super) fn set(_: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    let new = Item::whole(args[2].expect("not null"));
    let how = match flag(args[3]) {
        true => Edit::Set(new),
        false => Edit::Replace(new),
    };
    change(args, how, out.out)
}

/// `SET j[a][b] = x`, whose subscripts are the path. A null document is one of
/// nothing: an array if the first subscript is a number.
pub(super) fn set_part(numbered: bool, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    let path = array(args[1]);
    if (0..path.len()).any(|i| path.is_null(i)) {
        let message = "jsonb subscript in assignment must not be null";
        return Err(ExecError::new(SqlState::NullValueNotAllowed, message));
    }
    let new = args[2].map_or(Item::NULL, Item::whole);
    assign(args[0], numbered, &path, new, out.out).map(|()| true)
}

pub(super) fn insert(_: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    let new = Item::whole(args[2].expect("not null"));
    let how = match flag(args[3]) {
        true => Edit::After(new),
        false => Edit::Before(new),
    };
    change(args, how, out.out)
}

/// `jsonb_set_lax`: what a null stands for is said by the last argument.
pub(super) fn set_lax(cx: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    let [Some(doc), Some(_), new, Some(create), treatment] = args else {
        return Ok(false);
    };
    let unknown = || {
        let message = "null_value_treatment must be \"delete_key\", \"return_target\", \"use_json_null\", or \"raise_exception\"";
        ExecError::new(SqlState::InvalidParameterValue, message)
    };
    let treatment = treatment.ok_or_else(unknown)?;
    if new.is_some() {
        return set(cx, args, out);
    }
    match treatment {
        b"use_json_null" if flag(Some(create)) => change(args, Edit::Set(Item::NULL), out.out),
        b"use_json_null" => change(args, Edit::Replace(Item::NULL), out.out),
        b"delete_key" => change(args, Edit::Delete, out.out),
        b"return_target" => out.give(doc),
        b"raise_exception" => Err(ExecError::new(
            SqlState::NullValueNotAllowed,
            "JSON value must not be null",
        )
        .with_detail("Exception was raised because null_value_treatment is \"raise_exception\".")
        .with_hint("To avoid, either change the null_value_treatment argument or ensure that an SQL NULL is not passed.")),
        _ => Err(unknown()),
    }
}

/// The keys and values that `json_object` and `jsonb_object` are given: in
/// turn in one array, or in two.
struct Pairs<'a> {
    keys: ArrayRef<'a>,
    values: Option<ArrayRef<'a>>,
    len: usize,
}

impl<'a> Pairs<'a> {
    fn of(args: &[Arg<'a>]) -> Result<Pairs<'a>> {
        let keys = array(args[0]);
        let values = args.get(1).map(|a| array(*a));
        let len = |i| keys.dim(i).map_or(0, |d| d.len);
        let wrong = match (&values, keys.ndim()) {
            (Some(v), n) if n > 1 || n != v.ndim() => Some("wrong number of array subscripts"),
            (Some(v), _) if keys.len() != v.len() => Some("mismatched array dimensions"),
            (Some(_), _) | (None, 0) => None,
            (None, 1) => (len(0) % 2 != 0).then_some("array must have even number of elements"),
            (None, 2) => (len(1) != 2).then_some("array must have two columns"),
            (None, _) => Some("wrong number of array subscripts"),
        };
        if let Some(message) = wrong {
            return Err(subscripts(message));
        }
        let len = keys.len() / if values.is_some() { 1 } else { 2 };
        let pairs = Pairs { keys, values, len };
        if (0..len).any(|i| pairs.keys.is_null(pairs.key_at(i))) {
            let message = "null value not allowed for object key";
            return Err(ExecError::new(SqlState::NullValueNotAllowed, message));
        }
        Ok(pairs)
    }

    fn key_at(&self, i: usize) -> usize {
        if self.values.is_some() { i } else { 2 * i }
    }

    fn key(&self, i: usize) -> &'a [u8] {
        self.keys.raw(self.key_at(i))
    }

    fn value(&self, i: usize) -> Option<&'a [u8]> {
        match &self.values {
            Some(values) => values.item(i),
            None => self.keys.item(2 * i + 1),
        }
    }
}

pub(super) fn json_object(_: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    let pairs = Pairs::of(args)?;
    let out = &mut *out.out;
    out.byte(b'{')?;
    for i in 0..pairs.len {
        if i > 0 {
            out.put(b", ")?;
        }
        print_string(pairs.key(i), out)?;
        out.put(b" : ")?;
        match pairs.value(i) {
            Some(v) => print_string(v, out)?,
            None => out.put(b"null")?,
        }
    }
    out.byte(b'}')?;
    Ok(true)
}

pub(super) fn jsonb_object(_: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    let pairs = Pairs::of(args)?;
    let bytes = args.iter().flatten().map(|a| a.len()).sum();
    let value = |i| pairs.value(i).map_or(Item::NULL, Item::string);
    object(pairs.len, bytes, |i| pairs.key(i), value, out.out).map(|()| true)
}
