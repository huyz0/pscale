//! `SET a[i] = x` and `SET a[i:j] = b`: an array with some elements others.

use super::Bounds;
use super::call::{Arg, Sink, int};
use super::slice::{Spans, starts};
use crate::error::{ExecError, Result, SqlState};
use crate::types::array::{self, ArrayRef, ArrayWriter, Dim, MAX_DIMS, MAX_ITEMS};

fn wrong(message: &str) -> ExecError {
    ExecError::new(SqlState::ArraySubscriptError, message)
}

/// The dimensions of `a`, for a change.
fn dims_of(a: &ArrayRef<'_>) -> [Dim; MAX_DIMS] {
    let mut dims = [Dim { len: 1, lower: 1 }; MAX_DIMS];
    dims.iter_mut().zip(a.dims()).for_each(|(d, of)| *d = of);
    dims
}

/// An array of no elements in an assignment: a null is one.
fn base<'a>(a: Arg<'a>) -> Option<ArrayRef<'a>> {
    a.map(ArrayRef::of).filter(|a| a.ndim() > 0)
}

/// `args` are the array, the subscripts, and what is assigned: an element,
/// or, for a slice, an array whose elements are read in their order.
pub(super) fn set(
    bounds: Option<&[Bounds]>,
    args: &[Arg<'_>],
    out: &mut Sink<'_, '_>,
) -> Result<bool> {
    let [a, subscripts @ .., value] = args else {
        return Ok(false);
    };
    if subscripts.iter().any(Option::is_none) {
        let message = "array subscript in assignment must not be null";
        return Err(ExecError::new(SqlState::NullValueNotAllowed, message));
    }
    match (bounds, value) {
        (None, _) => element(*a, subscripts, *value, out),
        (Some(bounds), Some(b)) => slice(*a, bounds, subscripts, &ArrayRef::of(b), out),
        // Postgres leaves an array as it is that is assigned no array.
        (Some(_), None) => match a {
            Some(a) => out.give(a),
            None => {
                let _ = out.array(0)?;
                out.finish(&[])
            }
        },
    }
}

/// `array_set_element`.
fn element(
    a: Arg<'_>,
    subscripts: &[Arg<'_>],
    value: Arg<'_>,
    out: &mut Sink<'_, '_>,
) -> Result<bool> {
    let room = a.map_or(0, <[u8]>::len) + value.map_or(0, <[u8]>::len);
    let ndim = subscripts.len();
    let Some(a) = base(a) else {
        let mut dims = [Dim { len: 1, lower: 1 }; MAX_DIMS];
        dims.iter_mut()
            .zip(subscripts)
            .for_each(|(d, s)| d.lower = int(*s));
        array::items(&dims[..ndim])?;
        let (writer, data) = out.array(room)?;
        writer.push(value, data)?;
        return out.finish(&dims[..ndim]);
    };
    if a.ndim() != ndim {
        return Err(wrong("wrong number of array subscripts"));
    }
    if let [at] = subscripts {
        let at = int(*at);
        return one_dimension(&a, (at, at), room, out, |writer, data| {
            writer.push(value, data)
        });
    }
    let at = a.position(subscripts.iter().map(|s| int(*s)));
    let at = at.ok_or_else(|| wrong("array subscript out of range"))?;
    let (writer, data) = out.array(room)?;
    writer.extend(&a, 0..at, data)?;
    writer.push(value, data)?;
    writer.extend(&a, at + 1..a.len(), data)?;
    out.finish(&dims_of(&a)[..ndim])
}

/// `a`, of one dimension, with what `put` writes at the subscripts `at` to,
/// and including, `to`: the array grows to have them, with nulls between
/// them and its own.
fn one_dimension(
    a: &ArrayRef<'_>,
    (at, to): (i32, i32),
    room: usize,
    out: &mut Sink<'_, '_>,
    put: impl FnOnce(&mut ArrayWriter<'_>, &mut Vec<u8>) -> Result<()>,
) -> Result<bool> {
    let d = a.dim(0).unwrap_or(Dim { len: 0, lower: at });
    let (at, to) = (i64::from(at), i64::from(to));
    let (first, end) = (i64::from(d.lower), i64::from(d.lower) + i64::from(d.len));
    let lower = first.min(at);
    let len = i32::try_from(end.max(to + 1) - lower).map_err(|_| array::too_large(MAX_ITEMS))?;
    let lower = lower as i32;
    let dims = [Dim { len, lower }];
    array::items(&dims)?;
    // The elements of `a` in front of the new ones, and those behind.
    let before = (at.clamp(first, end) - first) as usize;
    let behind = ((to + 1).clamp(first, end) - first) as usize;
    let (writer, data) = out.array(room)?;
    writer.extend(a, 0..before, data)?;
    (end..at).try_for_each(|_| writer.null(data))?;
    put(writer, data)?;
    (to + 1..first).try_for_each(|_| writer.null(data))?;
    writer.extend(a, behind..a.len(), data)?;
    out.finish(&dims)
}

/// `array_set_slice`.
fn slice(
    a: Arg<'_>,
    bounds: &[Bounds],
    subscripts: &[Arg<'_>],
    from: &ArrayRef<'_>,
    out: &mut Sink<'_, '_>,
) -> Result<bool> {
    let mut given = subscripts.iter().map(|s| int(*s));
    let mut next = |is: bool| is.then(|| given.next()).flatten();
    let mut limits = [(None, None); MAX_DIMS];
    for (l, b) in limits.iter_mut().zip(bounds) {
        *l = (next(b.lower), next(b.upper));
    }
    let limits = &limits[..bounds.len()];
    let enough = |n: usize| match n > from.len() {
        true => Err(wrong("source array too small")),
        false => Ok(n),
    };
    let room = a.map_or(0, <[u8]>::len);
    let Some(a) = base(a) else {
        let mut dims = [Dim { len: 1, lower: 1 }; MAX_DIMS];
        for (d, l) in dims.iter_mut().zip(limits) {
            let (Some(lower), Some(upper)) = *l else {
                let detail = "When assigning to a slice of an empty array value, \
                              slice boundaries must be fully specified.";
                let e = wrong("array slice subscript must provide both boundaries");
                return Err(e.with_detail(detail));
            };
            let len = upper.checked_sub(lower).and_then(|n| n.checked_add(1));
            let len = len.ok_or_else(|| array::too_large(MAX_ITEMS))?;
            *d = Dim { len, lower };
        }
        let dims = &dims[..limits.len()];
        // How many there are is checked before where they begin.
        let mut lengths = [Dim { len: 1, lower: 0 }; MAX_DIMS];
        lengths
            .iter_mut()
            .zip(dims)
            .for_each(|(l, d)| l.len = d.len);
        let n = enough(array::items(&lengths[..dims.len()])?)?;
        array::items(dims)?;
        let (writer, data) = out.array(0)?;
        writer.extend(from, 0..n, data)?;
        return out.finish(dims);
    };
    if a.ndim() < limits.len() {
        return Err(wrong("wrong number of array subscripts"));
    }
    let mut spans: Spans = [(0, 1); MAX_DIMS];
    let mut whole = (0, 0);
    for (i, d) in a.dims().enumerate() {
        let (lower, upper) = limits.get(i).copied().unwrap_or_default();
        let (lower, upper) = (lower.unwrap_or(d.lower), upper.unwrap_or(d.upper()));
        if lower > upper {
            return Err(wrong("upper bound cannot be less than lower bound"));
        }
        if a.ndim() > 1 && (lower < d.lower || upper > d.upper()) {
            return Err(wrong("array subscript out of range"));
        }
        whole = (lower, upper);
        let len = i64::from(upper) - i64::from(lower) + 1;
        spans[i] = (
            i64::from(lower).abs_diff(d.lower.into()) as usize,
            len as usize,
        );
    }
    let spans = &spans[..a.ndim()];
    let n = spans.iter().map(|s| s.1).product();
    if a.ndim() == 1 {
        // What it grows to is checked before what it is given.
        let (d, (lower, upper)) = (dims_of(&a)[0], whole);
        let lower = i64::from(lower.min(d.lower));
        let upper = i64::from(upper.max(d.upper()));
        let len = i32::try_from(upper - lower + 1).map_err(|_| array::too_large(MAX_ITEMS))?;
        let lower = lower as i32;
        array::items(&[Dim { len, lower }])?;
        enough(n)?;
        return one_dimension(&a, whole, room, out, |writer, data| {
            writer.extend(from, 0..n, data)
        });
    }
    enough(n)?;
    let (writer, data) = out.array(room)?;
    let run = spans[a.ndim() - 1].1;
    let (mut kept, mut read) = (0, 0);
    for at in starts(&a, spans) {
        writer.extend(&a, kept..at, data)?;
        writer.extend(from, read..read + run, data)?;
        (kept, read) = (at + run, read + run);
    }
    writer.extend(&a, kept..a.len(), data)?;
    out.finish(&dims_of(&a)[..a.ndim()])
}
