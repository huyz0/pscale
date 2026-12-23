//! `SET j['a'][3] = x`: a document with the value where the subscripts lead,
//! and the containers on the way there made where there are none
//! (`setPath` with `JB_PATH_FILL_GAPS`).

use super::builder::too_large;
use super::edit::{Change, apply, place, wrong};
use super::write::{Open, Writer};
use super::{Around, Item, JsonbRef, MAX_BYTES, Shape, trailer};
use crate::error::{ExecError, Result};
use crate::func::kernel::Out;
use crate::scalar::json::get::integer;
use crate::types::array::ArrayRef;

/// Where a step leads in a container.
enum Place {
    /// To this entry.
    Entry(usize),
    /// To a key that is not there and would be this one.
    Key(usize),
    /// To an element so many behind the last and the next.
    Behind(usize),
}

/// Follows step `level`, or says why there can be no value there.
fn follow(of: &JsonbRef<'_>, step: &[u8], level: usize) -> Result<Place> {
    if of.shape == Shape::Object {
        return Ok(match of.search(step, 0) {
            Ok(at) => Place::Entry(of.len + at),
            Err(at) => Place::Key(at),
        });
    }
    let at = place(step, level)?;
    match of.index(at) {
        Some(at) => Ok(Place::Entry(at)),
        None if at < 0 => Err(wrong(&format!(
            "path element at position {} is out of range: {at}",
            level + 1
        ))),
        None => Ok(Place::Behind(at as usize - of.len)),
    }
}

/// How many nulls stand before an element that is made alone in an array;
/// `None` for the key of an object.
fn nulls_before(step: &[u8]) -> Option<usize> {
    integer(step).map(|at| at.max(0) as usize)
}

#[cold]
fn scalar() -> ExecError {
    wrong("cannot replace existing key").with_detail(
        "The path assumes key is a composite object, but it is a scalar value.".to_owned(),
    )
}

/// How many nulls are made; the error if the path can not be followed.
fn gaps(mut of: JsonbRef<'_>, path: &ArrayRef<'_>) -> Result<usize> {
    let made = |from: usize| -> usize {
        let steps = from..path.len();
        steps.filter_map(|i| nulls_before(path.raw(i))).sum()
    };
    for level in 0..path.len() {
        if of.shape == Shape::Scalar {
            return Err(scalar());
        }
        match follow(&of, path.raw(level), level)? {
            Place::Entry(_) if level + 1 == path.len() => break,
            Place::Entry(at) => of = of.item(at).container().ok_or_else(scalar)?,
            Place::Key(_) => return Ok(made(level + 1)),
            Place::Behind(n) => return Ok(n + made(level + 1)),
        }
    }
    Ok(0)
}

/// `jsonb_set_element`: `doc`, or an array or object of nothing for a null,
/// with `new` where `path`, which has no null, leads.
pub(crate) fn assign(
    doc: Option<&[u8]>,
    array: bool,
    path: &ArrayRef<'_>,
    new: Item<'_>,
    out: &mut Out<'_>,
) -> Result<()> {
    let empty = trailer(if array { Shape::Array } else { Shape::Object }, 0);
    let doc = doc.unwrap_or(&empty);
    let mut of = JsonbRef::of(doc);
    let gaps = gaps(of, path)?;
    if gaps > MAX_BYTES / 4 {
        return Err(too_large(Shape::Array));
    }
    let steps: usize = (0..path.len()).map(|i| path.raw(i).len() + 16).sum();
    // A null takes no bytes but its note.
    let mut w = Writer::new(doc.len() + new.bytes.len() + steps + 4 * gaps, out)?;
    let mut around: Around<(JsonbRef<'_>, usize, Open)> = Around::default();
    for level in 0..path.len() {
        let step = path.raw(level);
        let to = follow(&of, step, level)?;
        let open = w.open(of.shape);
        let len = match to {
            Place::Entry(at) if level + 1 == path.len() => {
                apply(&of, &open, Change::Replace(at), new, &mut w)?
            }
            Place::Entry(at) => {
                w.run(&open, &of, 0, at)?;
                around.push((of, at, open));
                of = of.item(at).container().ok_or_else(scalar)?;
                continue;
            }
            Place::Key(at) => {
                w.run(&open, &of, 0, at)?;
                w.item(&open, Item::string(step))?;
                w.run(&open, &of, at, of.len + at)?;
                chain(path, level + 1, new, &open, &mut w)?;
                w.run(&open, &of, of.len + at, of.entries())?;
                of.len + 1
            }
            Place::Behind(n) => {
                w.run(&open, &of, 0, of.len)?;
                nulls(n, &open, &mut w)?;
                chain(path, level + 1, new, &open, &mut w)?;
                of.len + n + 1
            }
        };
        let mut inner = (open, len);
        while let Some((of, child, open)) = around.pop() {
            w.close(inner.0, inner.1, Some(&open))?;
            w.run(&open, &of, child + 1, of.entries())?;
            inner = (open, of.len);
        }
        w.close(inner.0, inner.1, None)?;
        break;
    }
    w.finish()
}

fn nulls(n: usize, of: &Open, w: &mut Writer<'_, '_>) -> Result<()> {
    (0..n).try_for_each(|_| w.item(of, Item::NULL))
}

/// `push_path`: the value as the next in `of`, in a container of its own for
/// each step from `level` on.
fn chain(
    path: &ArrayRef<'_>,
    level: usize,
    new: Item<'_>,
    of: &Open,
    w: &mut Writer<'_, '_>,
) -> Result<()> {
    let mut made: Around<(Open, usize)> = Around::default();
    let mut last = (*of, 0);
    for level in level..path.len() {
        made.push(last);
        let step = path.raw(level);
        last = match nulls_before(step) {
            Some(n) => {
                let open = w.open(Shape::Array);
                nulls(n, &open, w)?;
                (open, n + 1)
            }
            None => {
                let open = w.open(Shape::Object);
                w.item(&open, Item::string(step))?;
                (open, 1)
            }
        };
    }
    w.item(&last.0, new)?;
    while let Some(outer) = made.pop() {
        w.close(last.0, last.1, Some(&outer.0))?;
        last = outer;
    }
    Ok(())
}
