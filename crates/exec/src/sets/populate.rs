//! A value of any type from one in a document (`populate_record_field`).

use super::members::Strings;
use crate::batch::{Column, Values};
use crate::error::{ExecError, Result, SqlState};
use crate::func::kernel::Out;
use crate::scalar::cast::{input, parse};
use crate::scalar::eval::Env;
use crate::scalar::json::get::{Scan, give_text, value_text, with_string};
use crate::scalar::json::{print, print_scalar, print_string};
use crate::types::array::{ArrayWriter, Dim, MAX_DIMS, too_deep};
use crate::types::jsonb::number::short;
use crate::types::jsonb::{Around, Item, Place, Shape, Tag};
use crate::types::packed::pack;
use crate::types::{Datum, SqlType, TypeKind};

/// What the values of a record are made with.
pub(super) struct Work<'b> {
    /// A text on its way to a value.
    pub scratch: Out<'b>,
    /// The dimensions of an array: how long each is, once one of its arrays
    /// ended, and how long the one not ended is.
    pub dims: Vec<(Option<i32>, i32)>,
}

/// A value in a document.
#[derive(Clone, Copy)]
pub(super) enum Val<'a> {
    /// Its text in a `json`.
    Text(&'a [u8]),
    /// In a `jsonb`.
    Item(Item<'a>),
}

/// The elements of an array.
#[derive(Clone, Copy)]
enum Elements<'a> {
    Text(Scan<'a>),
    Items(Place<'a>),
}

impl<'a> Elements<'a> {
    #[inline]
    fn next(&mut self) -> Option<Val<'a>> {
        match self {
            Elements::Text(s) => s.element().map(Val::Text),
            Elements::Items(p) => (!p.is_last()).then(|| Val::Item(p.value())),
        }
    }
}

impl<'a> Val<'a> {
    fn is_null(self) -> bool {
        match self {
            Val::Text(v) => v == b"null",
            Val::Item(i) => i.tag == Tag::Null,
        }
    }

    fn is_string(self) -> bool {
        match self {
            Val::Text(v) => v.first() == Some(&b'"'),
            Val::Item(i) => i.tag == Tag::String,
        }
    }

    /// Its elements, if it is an array.
    fn elements(self) -> Option<Elements<'a>> {
        match self {
            Val::Text(text) => match text {
                [b'[', ..] => Some(Elements::Text(Scan { text, at: 1 })),
                _ => None,
            },
            Val::Item(i) => {
                let of = i.container().filter(|c| c.shape() == Shape::Array)?;
                Some(Elements::Items(Place::new(of)))
            }
        }
    }

    /// Writes its text: a string as it is, without quotes and escapes.
    fn write_text(self, out: &mut Out<'_>) -> Result<()> {
        match self {
            Val::Text(v) => value_text(v, out)?,
            Val::Item(i) => give_text(Some(i), out)?,
        };
        Ok(())
    }

    /// That text, which `scratch` has if it is nowhere else.
    fn text<'t>(self, scratch: &'t mut Out<'_>) -> Result<&'t str>
    where
        'a: 't,
    {
        let bytes = match self {
            Val::Item(i) if i.tag == Tag::String => i.bytes,
            Val::Text(v) if !v.contains(&b'\\') => match v {
                [b'"', inner @ .., b'"'] => inner,
                _ => v,
            },
            _ => {
                scratch.clear();
                self.write_text(scratch)?;
                scratch.written()
            }
        };
        Ok(std::str::from_utf8(bytes).unwrap_or_default())
    }

    /// The same as a `json`.
    fn write_json(self, out: &mut Out<'_>) -> Result<()> {
        match self {
            // Postgres writes the string anew.
            Val::Text(v) if v.first() == Some(&b'"') && v.contains(&b'\\') => {
                with_string(v, |s| print_string(s, out))
            }
            Val::Text(v) => out.put(v),
            Val::Item(i) => match i.container() {
                Some(c) => print(c, false, out),
                None => print_scalar(i, out),
            },
        }
    }

    /// The whole number of this type that it is, if that is quick to see.
    #[inline]
    fn integer(self, kind: TypeKind) -> Option<Datum> {
        let Val::Item(i) = self else { return None };
        let (v, 0) = short(i.tag, i.bytes)? else {
            return None;
        };
        match kind {
            TypeKind::Int2 => v.try_into().ok().map(Datum::Int2),
            TypeKind::Int4 => v.try_into().ok().map(Datum::Int4),
            TypeKind::Int8 => Some(Datum::Int8(v)),
            _ => None,
        }
    }

    /// The value of type `ty` that the type's input function reads.
    fn datum(self, ty: SqlType, scratch: &mut Out<'_>, env: &Env<'_>) -> Result<Datum> {
        if let Some(d) = self.integer(ty.kind) {
            return Ok(d);
        }
        input(self.text(scratch)?, ty, env)
    }

    /// Writes the bytes that a value of type `ty` has in a column of strings.
    fn write(
        self,
        ty: SqlType,
        out: &mut Out<'_>,
        scratch: &mut Out<'_>,
        env: &Env<'_>,
    ) -> Result<()> {
        match (ty.kind, self) {
            (TypeKind::Json, _) => return self.write_json(out),
            (TypeKind::Jsonb, Val::Item(i)) => {
                i.write(out.spare(i.bytes.len() + 8)?);
                return Ok(());
            }
            (TypeKind::Jsonb, Val::Text(v)) => {
                let text = std::str::from_utf8(v).unwrap_or_default();
                let d = parse(text, ty, env)?;
                return out.put(d.bytes().unwrap_or_default());
            }
            (TypeKind::Text | TypeKind::Varchar, _) => {
                let before = out.len();
                self.write_text(out)?;
                let most = ty.max_chars().map_or(usize::MAX, |n| n as usize);
                if out.len() - before <= most {
                    return Ok(());
                }
                out.cut(before);
            }
            _ => {}
        }
        let d = self.datum(ty, scratch, env)?;
        match d.bytes() {
            Some(b) => out.put(b),
            None => {
                pack(&d, out.spare(32)?);
                Ok(())
            }
        }
    }

    /// Writes the array of `element`s that an array of arrays is.
    fn write_array(
        self,
        element: SqlType,
        name: &[u8],
        out: &mut Out<'_>,
        work: &mut Work<'_>,
        env: &Env<'_>,
    ) -> Result<()> {
        let mut now = self.elements().ok_or_else(|| expected_array(name, &[]))?;
        let mut writer = ArrayWriter::new(element.kind, env.budget);
        writer.start(out.buffer());
        let mut around = Around::default();
        let Work { scratch, dims } = work;
        dims.clear();
        dims.push((None, 0));
        // The dimension that has the elements, once that is known.
        let mut last = None;
        loop {
            let level = around.len();
            let Some(value) = now.next() else {
                last = last.or(Some(level));
                let (len, now_at) = &mut dims[level];
                let size = std::mem::take(now_at);
                if *len.get_or_insert(size) != size {
                    return Err(uneven());
                }
                match around.pop() {
                    Some(outer) => now = outer,
                    None => break,
                }
                dims[level - 1].1 += 1;
                continue;
            };
            let inner = value.elements();
            if last.is_none() && inner.is_none() {
                last = Some(level);
            }
            if last == Some(level) {
                if value.is_null() {
                    writer.null(out.buffer())?;
                } else {
                    value.write(element, out, scratch, env)?;
                    writer.item(out.buffer())?;
                }
                dims[level].1 += 1;
                continue;
            }
            let Some(inner) = inner else {
                return Err(expected_array(name, &dims[..=level]));
            };
            around.push(now);
            now = inner;
            if dims.len() == around.len() {
                dims.push((None, 0));
            }
        }
        let mut shape = [Dim { len: 0, lower: 1 }; MAX_DIMS];
        for (to, (len, _)) in shape.iter_mut().zip(&*dims) {
            to.len = len.unwrap_or(0);
        }
        let ndim = last.map_or(1, |last| last + 1);
        // Refused only now: Postgres reads the elements first.
        if ndim > MAX_DIMS {
            return Err(too_deep(ndim));
        }
        let tail = writer.tail(ndim);
        out.spare(tail)?;
        writer.finish(&shape[..ndim], out.buffer());
        Ok(())
    }
}

#[cold]
fn uneven() -> ExecError {
    let e = ExecError::new(SqlState::InvalidTextRepresentation, "malformed JSON array");
    e.with_detail("Multidimensional arrays must have sub-arrays with matching dimensions.")
}

/// The value at `places` in that of the key `name` is no array.
#[cold]
fn expected_array(name: &[u8], places: &[(Option<i32>, i32)]) -> ExecError {
    let name = String::from_utf8_lossy(name);
    let e = ExecError::new(SqlState::InvalidTextRepresentation, "expected JSON array");
    if places.is_empty() {
        return e.with_hint(format!("See the value of key \"{name}\"."));
    }
    let places: String = places.iter().map(|(_, i)| format!("[{i}]")).collect();
    e.with_hint(format!("See the array element {places} of key \"{name}\"."))
}

/// Appends a value to a column that is called `name`.
pub(super) fn put(
    value: Option<Val<'_>>,
    to: &mut Column,
    name: &[u8],
    work: &mut Work<'_>,
    env: &Env<'_>,
) -> Result<()> {
    let Some(value) = value.filter(|v| !v.is_null()) else {
        return to.push(&Datum::Null);
    };
    let ty = to.ty;
    if !matches!(to.values, Values::Bytes { .. }) {
        return to.push(&value.datum(ty, &mut work.scratch, env)?);
    }
    let mut strings = Strings::of(to, env);
    let done = strings.row(|out| {
        match ty.element() {
            // Of a string the array's own input function makes one.
            Some(element) if !value.is_string() => {
                value.write_array(element, name, out, work, env)?;
            }
            _ => value.write(ty, out, &mut work.scratch, env)?,
        }
        Ok(true)
    });
    strings.close(done.is_ok());
    done
}
