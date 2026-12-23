//! Documents changed: joined, and with values set, put in or taken out
//! (`jsonb_concat`, `jsonb_delete`, `setPath`).

use super::builder::too_long;
use super::write::{Open, Writer};
use super::{Around, Item, JsonbRef, MAX_BYTES, Shape, Tag, key_order};
use crate::error::{ExecError, Result, SqlState};
use crate::func::kernel::Out;
use crate::scalar::json::get::integer;
use crate::types::array::ArrayRef;

/// `a || b`.
pub(crate) fn concat(a: &[u8], b: &[u8], out: &mut Out<'_>) -> Result<()> {
    let (x, y) = (JsonbRef::of(a), JsonbRef::of(b));
    let objects = [x.shape, y.shape].map(|s| s == Shape::Object);
    if objects[0] == objects[1] {
        if x.len == 0 && y.shape != Shape::Scalar {
            return out.put(b);
        }
        if y.len == 0 && x.shape != Shape::Scalar {
            return out.put(a);
        }
    }
    let mut w = Writer::new(a.len() + b.len() + 16, out)?;
    if objects == [true, true] {
        merge(&x, &y, &mut w)?;
        return w.finish();
    }
    let array = w.open(Shape::Array);
    let mut len = 0;
    for (of, bytes) in [(x, a), (y, b)] {
        if of.shape == Shape::Object {
            w.item(&array, Item::nested(bytes))?;
            len += 1;
        } else {
            w.run(&array, &of, 0, of.len)?;
            len += of.len;
        }
    }
    w.close(array, len, None)?;
    w.finish()
}

/// An object of the pairs of two; of equal keys the second's counts.
fn merge(a: &JsonbRef<'_>, b: &JsonbRef<'_>, w: &mut Writer<'_, '_>) -> Result<()> {
    let object = w.open(Shape::Object);
    // Where each of `b`'s keys goes among `a`'s, and whether it is there.
    let mut order = std::mem::take(&mut w.notes.order);
    let (mut from, mut both) = (0, 0);
    for i in 0..b.len {
        let (at, found) = match a.search(b.key(i), from) {
            Ok(at) => (at, true),
            Err(at) => (at, false),
        };
        order.push((at as u32) << 1 | u32::from(found));
        from = at + usize::from(found);
        both += usize::from(found);
    }
    // The keys, then the values.
    for (x, y) in [(0, 0), (a.len, b.len)] {
        let mut from = 0;
        for (i, o) in order.iter().enumerate() {
            let at = (o >> 1) as usize;
            w.run(&object, a, x + from, x + at)?;
            w.run(&object, b, y + i, y + i + 1)?;
            from = at + (o & 1) as usize;
        }
        w.run(&object, a, x + from, x + a.len)?;
    }
    w.notes.order = order;
    w.close(object, a.len + b.len - both, None)
}

/// An object of `n` keys and their values, of about `bytes` together; of
/// equal keys the last counts.
pub(crate) fn object<'a>(
    n: usize,
    bytes: usize,
    key: impl Fn(usize) -> &'a [u8],
    value: impl Fn(usize) -> Item<'a>,
    out: &mut Out<'_>,
) -> Result<()> {
    let mut w = Writer::new(bytes + 16 * n + 4, out)?;
    let mut order = std::mem::take(&mut w.notes.order);
    order.extend(0..n as u32);
    let key = |i: u32| key(i as usize);
    if !order.is_sorted_by(|a, b| key_order(key(*a), key(*b)).is_lt()) {
        order.sort_unstable_by(|a, b| key_order(key(*a), key(*b)).then(b.cmp(a)));
        order.dedup_by(|b, a| key(*a) == key(*b));
    }
    let object = w.open(Shape::Object);
    let keys = order.iter().map(|i| Item::string(key(*i)));
    let values = order.iter().map(|i| value(*i as usize));
    for item in keys.chain(values) {
        if item.bytes.len() > MAX_BYTES {
            return Err(too_long(item.tag));
        }
        w.item(&object, item)?;
    }
    let len = order.len();
    w.notes.order = order;
    w.close(object, len, None)?;
    w.finish()
}

/// A document without the elements or pairs that `drop` notes, in order.
fn without(
    doc: &[u8],
    of: &JsonbRef<'_>,
    out: &mut Out<'_>,
    drop: impl FnOnce(&mut Vec<u32>),
) -> Result<()> {
    let mut w = Writer::new(doc.len(), out)?;
    let mut order = std::mem::take(&mut w.notes.order);
    drop(&mut order);
    if order.is_empty() {
        w.notes.order = order;
        return w.instead(doc);
    }
    let whole = w.open(of.shape);
    let parts: &[usize] = match of.shape {
        Shape::Object => &[0, of.len],
        _ => &[0],
    };
    for part in parts {
        let mut from = 0;
        for at in order.iter().map(|at| *at as usize) {
            w.run(&whole, of, part + from, part + at)?;
            from = at + 1;
        }
        w.run(&whole, of, part + from, part + of.len)?;
    }
    let len = of.len - order.len();
    w.notes.order = order;
    w.close(whole, len, None)?;
    w.finish()
}

/// `jsonb - text` and `jsonb - text[]`: without these keys, or the strings
/// among its elements that are one of them.
pub(crate) fn delete_keys<'k>(
    doc: &[u8],
    keys: impl Iterator<Item = &'k [u8]> + Clone,
    out: &mut Out<'_>,
) -> Result<()> {
    let of = container(doc, "cannot delete from scalar")?;
    without(doc, &of, out, |gone| {
        if of.shape == Shape::Object {
            for at in keys.filter_map(|k| of.find(k)) {
                // Among the keys may be the same ones over and over.
                if gone.len() == 2 * of.len {
                    gone.sort_unstable();
                    gone.dedup();
                }
                gone.push(at as u32);
            }
            gone.sort_unstable();
            gone.dedup();
            return;
        }
        for (i, v) in of.values().enumerate() {
            if v.tag == Tag::String && keys.clone().any(|k| k == v.bytes) {
                gone.push(i as u32);
            }
        }
    })
}

/// `jsonb - integer`.
pub(crate) fn delete_element(doc: &[u8], at: i32, out: &mut Out<'_>) -> Result<()> {
    let of = container(doc, "cannot delete from scalar")?;
    if of.shape == Shape::Object {
        return Err(wrong("cannot delete from object using integer index"));
    }
    without(doc, &of, out, |gone| {
        gone.extend(of.index(at).map(|i| i as u32));
    })
}

/// The container that a document is, or the error that it is none.
fn container<'a>(doc: &'a [u8], error: &str) -> Result<JsonbRef<'a>> {
    let of = JsonbRef::of(doc);
    match of.shape {
        Shape::Scalar => Err(wrong(error)),
        _ => Ok(of),
    }
}

#[cold]
pub(super) fn wrong(message: &str) -> ExecError {
    ExecError::new(SqlState::InvalidParameterValue, message)
}

/// `jsonb_strip_nulls`: every object in it without the pairs whose value is
/// null.
pub(crate) fn strip_nulls(doc: &[u8], out: &mut Out<'_>) -> Result<()> {
    let of = JsonbRef::of(doc);
    if of.shape == Shape::Scalar {
        return out.put(doc);
    }
    /// A container that is being copied.
    #[derive(Clone, Copy)]
    struct Copying<'a> {
        of: JsonbRef<'a>,
        open: Open,
        next: usize,
        kept: usize,
    }
    fn enter<'a>(of: JsonbRef<'a>, w: &mut Writer<'_, '_>) -> Result<Copying<'a>> {
        let (open, mut kept) = (w.open(of.shape), of.len);
        if of.shape == Shape::Object {
            kept = 0;
            for i in (0..of.len).filter(|i| of.value(*i).tag != Tag::Null) {
                w.item(&open, Item::string(of.key(i)))?;
                kept += 1;
            }
        }
        Ok(Copying {
            of,
            open,
            next: 0,
            kept,
        })
    }
    let mut w = Writer::new(doc.len(), out)?;
    let mut around = Around::default();
    let mut now = enter(of, &mut w)?;
    loop {
        if now.next == now.of.len {
            let outer: Option<Copying<'_>> = around.pop();
            w.close(now.open, now.kept, outer.as_ref().map(|o| &o.open))?;
            match outer {
                Some(outer) => now = outer,
                None => return w.finish(),
            }
            continue;
        }
        let v = now.of.value(now.next);
        now.next += 1;
        match v.container() {
            Some(inner) => {
                around.push(now);
                now = enter(inner, &mut w)?;
            }
            None if v.tag == Tag::Null && now.of.shape == Shape::Object => {}
            None => w.item(&now.open, v)?,
        }
    }
}

/// What is done where a path leads.
#[derive(Clone, Copy)]
pub(crate) enum Edit<'n> {
    /// The value there is taken out.
    Delete,
    /// It is replaced, if there is one.
    Replace(Item<'n>),
    /// It is replaced, or put there.
    Set(Item<'n>),
    /// One is put before the element there, or as the value of a new key.
    Before(Item<'n>),
    /// The same behind the element.
    After(Item<'n>),
}

/// What a container becomes in which a path ends.
pub(super) enum Change<'k> {
    /// Entry `at` gives way to the value.
    Replace(usize),
    /// The value goes before element `at`.
    Insert(usize),
    /// The key and the value go before pair `at`.
    Add(usize, &'k [u8]),
    /// Element or pair `at` goes.
    Remove(usize),
}

/// `setPath`: a document changed where a path leads; the same if it leads
/// nowhere.
pub(crate) fn edit(
    doc: &[u8],
    path: &ArrayRef<'_>,
    edit: Edit<'_>,
    out: &mut Out<'_>,
) -> Result<()> {
    if path.ndim() > 1 {
        let message = "wrong number of array subscripts";
        return Err(ExecError::new(SqlState::ArraySubscriptError, message));
    }
    let mut of = container(
        doc,
        match edit {
            Edit::Delete => "cannot delete path in scalar",
            _ => "cannot set path in scalar",
        },
    )?;
    let empty = of.len == 0 && matches!(edit, Edit::Delete | Edit::Replace(_));
    if empty || path.len() == 0 {
        return out.put(doc);
    }
    let new = match &edit {
        Edit::Delete => Item::NULL,
        Edit::Replace(v) | Edit::Set(v) | Edit::Before(v) | Edit::After(v) => *v,
    };
    let more = new.bytes.len() + path.raw(path.len() - 1).len() + 16;
    let mut w = Writer::new(doc.len() + more, out)?;
    let mut around: Around<(JsonbRef<'_>, usize, Open)> = Around::default();
    for level in 0..path.len() {
        let Some(step) = path.item(level) else {
            return Err(null_step(level));
        };
        if level + 1 == path.len() {
            let Some(change) = change(&of, step, level, &edit)? else {
                return w.instead(doc);
            };
            let open = w.open(of.shape);
            let len = apply(&of, &open, change, new, &mut w)?;
            let mut inner = (open, len);
            while let Some((of, child, open)) = around.pop() {
                w.close(inner.0, inner.1, Some(&open))?;
                w.run(&open, &of, child + 1, of.entries())?;
                inner = (open, of.len);
            }
            w.close(inner.0, inner.1, None)?;
            return w.finish();
        }
        let child = match of.shape {
            Shape::Object => of.find(step).map(|i| of.len + i),
            _ => of.index(place(step, level)?),
        };
        let Some(child) = child else {
            return w.instead(doc);
        };
        let open = w.open(of.shape);
        w.run(&open, &of, 0, child)?;
        around.push((of, child, open));
        match of.item(child).container() {
            Some(inner) => of = inner,
            // Postgres looks at the step behind a scalar only for a null.
            None if path.is_null(level + 1) => return Err(null_step(level + 1)),
            None => return w.instead(doc),
        }
    }
    w.instead(doc)
}

#[cold]
fn null_step(level: usize) -> ExecError {
    let message = format!("path element at position {} is null", level + 1);
    ExecError::new(SqlState::NullValueNotAllowed, message)
}

/// A step's place in an array.
pub(super) fn place(step: &[u8], level: usize) -> Result<i32> {
    integer(step).ok_or_else(|| {
        ExecError::new(
            SqlState::InvalidTextRepresentation,
            format!(
                "path element at position {} is not an integer: \"{}\"",
                level + 1,
                String::from_utf8_lossy(step)
            ),
        )
    })
}

/// What the last step of a path does to the container it is in; `None` if
/// nothing.
fn change<'k>(
    of: &JsonbRef<'_>,
    step: &'k [u8],
    level: usize,
    edit: &Edit<'_>,
) -> Result<Option<Change<'k>>> {
    let creates = !matches!(edit, Edit::Delete | Edit::Replace(_));
    if of.shape == Shape::Object {
        return Ok(match (of.search(step, 0), edit) {
            (Ok(at), Edit::Delete) => Some(Change::Remove(at)),
            (Ok(at), Edit::Replace(_) | Edit::Set(_)) => Some(Change::Replace(of.len + at)),
            (Ok(_), _) => {
                return Err(wrong("cannot replace existing key")
                    .with_hint("Try using the function jsonb_set to replace key value."));
            }
            (Err(at), _) => creates.then_some(Change::Add(at, step)),
        });
    }
    let at = place(step, level)?;
    Ok(match (of.index(at), edit) {
        (Some(at), Edit::Delete) => Some(Change::Remove(at)),
        (Some(at), Edit::Replace(_) | Edit::Set(_)) => Some(Change::Replace(at)),
        (Some(at), Edit::Before(_)) => Some(Change::Insert(at)),
        (Some(at), Edit::After(_)) => Some(Change::Insert(at + 1)),
        // Beyond one of its ends, it goes there.
        (None, _) => creates.then_some(Change::Insert(if at < 0 { 0 } else { of.len })),
    })
}

/// Writes a container changed; gives how many elements or pairs it has.
pub(super) fn apply(
    of: &JsonbRef<'_>,
    open: &Open,
    change: Change<'_>,
    new: Item<'_>,
    w: &mut Writer<'_, '_>,
) -> Result<usize> {
    let all = of.entries();
    match change {
        Change::Replace(at) => {
            w.run(open, of, 0, at)?;
            w.item(open, new)?;
            w.run(open, of, at + 1, all)?;
            Ok(of.len)
        }
        Change::Insert(at) => {
            w.run(open, of, 0, at)?;
            w.item(open, new)?;
            w.run(open, of, at, all)?;
            Ok(of.len + 1)
        }
        Change::Add(at, key) => {
            w.run(open, of, 0, at)?;
            w.item(open, Item::string(key))?;
            w.run(open, of, at, of.len + at)?;
            w.item(open, new)?;
            w.run(open, of, of.len + at, all)?;
            Ok(of.len + 1)
        }
        Change::Remove(at) => {
            w.run(open, of, 0, at)?;
            if of.shape == Shape::Object {
                w.run(open, of, at + 1, of.len + at)?;
                w.run(open, of, of.len + at + 1, all)?;
            } else {
                w.run(open, of, at + 1, all)?;
            }
            Ok(of.len - 1)
        }
    }
}
