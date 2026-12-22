//! `a[i]` and `a[i:j]`.

use std::borrow::Cow;

use super::Bounds;
use super::call::{Arg, Sink, array, int, push_packed};
use crate::batch::{Column, Sel, Values, offset, push_default};
use crate::bitmap::Bitmap;
use crate::error::Result;
use crate::eval::Val;
use crate::types::array::{ArrayRef, Dim, MAX_DIMS};
use crate::types::{Datum, SqlType};

/// The element the subscripts name; null if there is none.
pub(super) fn element(args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    let a = array(args[0]);
    let at = a.position(args[1..].iter().map(|s| int(*s)));
    match at.and_then(|i| a.item(i)) {
        Some(b) => out.give(b),
        None => Ok(false),
    }
}

/// `a[i]` where every row's subscript is the same, or a column: elements go
/// from the arrays to the result without a stop.
pub(super) fn fast(
    args: &[Val<'_>],
    ty: SqlType,
    n: usize,
    sel: Sel<'_>,
) -> Option<Result<Val<'static>>> {
    let [Val::Col(arrays), subscript] = args else {
        return None;
    };
    let same = match subscript {
        Val::Const(Datum::Int4(s), _) => Some(*s),
        Val::Const(..) => return None,
        Val::Col(_) => None,
    };
    let each: &[i32] = match subscript {
        Val::Col(c) => match &c.values {
            Values::I32(v) => v,
            _ => return None,
        },
        Val::Const(..) => &[],
    };
    let valid = |i: usize| {
        arrays.is_valid(i)
            && match subscript {
                Val::Col(c) => c.is_valid(i),
                Val::Const(..) => true,
            }
    };
    let run = || -> Result<Val<'static>> {
        let mut values = Values::with_capacity(ty, n)?;
        let mut bits = Bitmap::all_set(n);
        let mut any_null = false;
        let mut next = 0;
        let mut res = Ok(());
        let kind = ty.kind;
        sel.for_each(|i| {
            if res.is_err() {
                return;
            }
            while next < i {
                res = push_default(&mut values);
                next += 1;
            }
            next += 1;
            let item = valid(i).then(|| ArrayRef::of(arrays.values.bytes(i)));
            let item = item.and_then(|a| {
                let s = same.unwrap_or_else(|| each[i]);
                a.position(std::iter::once(s)).and_then(|at| a.item(at))
            });
            res = res.clone().and(match (item, &mut values) {
                (None, values) => {
                    bits.set(i, false);
                    any_null = true;
                    push_default(values)
                }
                (Some(b), Values::Bytes { offsets, data }) => {
                    data.extend_from_slice(b);
                    offset(data.len()).map(|end| offsets.push(end))
                }
                (Some(b), values) => {
                    push_packed(values, kind, b);
                    Ok(())
                }
            });
        });
        res?;
        while next < n {
            push_default(&mut values)?;
            next += 1;
        }
        Ok(Val::Col(Cow::Owned(Column {
            ty,
            values,
            validity: any_null.then_some(bits),
            charge: None,
        })))
    };
    Some(run())
}

/// `array_get_slice`: the elements within the bounds, in as many dimensions
/// as the array has, their subscripts counted from 1.
pub(super) fn slice(bounds: &[Bounds], args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    let mut given = args[1..].iter().map(|a| int(*a));
    let mut limits = [(None, None); MAX_DIMS];
    for (l, b) in limits.iter_mut().zip(bounds) {
        *l = (
            b.lower.then(|| given.next().unwrap_or(1)),
            b.upper.then(|| given.next().unwrap_or(1)),
        );
    }
    cut(&array(args[0]), &limits[..bounds.len()], out)
}

/// The part of `a` within `limits`, a lower and an upper one for each of its
/// first dimensions; an empty array if there is none.
pub(super) fn cut(
    a: &ArrayRef<'_>,
    limits: &[(Option<i32>, Option<i32>)],
    out: &mut Sink<'_, '_>,
) -> Result<bool> {
    let empty = |out: &mut Sink<'_, '_>| {
        let _ = out.array(0)?;
        out.finish(&[])
    };
    let ndim = a.ndim();
    if ndim < limits.len() || ndim == 0 {
        return empty(out);
    }
    // Each dimension's first element and how many there are of it.
    let mut spans: Spans = [(0, 1); MAX_DIMS];
    let mut dims = [Dim { len: 1, lower: 1 }; MAX_DIMS];
    for (i, d) in a.dims().enumerate() {
        let (lower, upper) = limits.get(i).copied().unwrap_or_default();
        let lower = lower.map_or(d.lower, |l| l.max(d.lower));
        let upper = upper.map_or(d.upper(), |u| u.min(d.upper()));
        if lower > upper {
            return empty(out);
        }
        let from = i64::from(lower) - i64::from(d.lower);
        let len = (i64::from(upper) - i64::from(lower) + 1) as i32;
        spans[i] = (from as usize, len as usize);
        dims[i].len = len;
    }
    let (spans, dims) = (&spans[..ndim], &dims[..ndim]);
    let run = spans[ndim - 1].1;
    let (writer, data) = out.array(0)?;
    for at in starts(a, spans) {
        writer.extend(a, at..at + run, data)?;
    }
    out.finish(dims)
}

/// For each dimension, how many elements are in front of a slice's first and
/// how many it has.
pub(super) type Spans = [(usize, usize); MAX_DIMS];

/// Where in `a` each run of elements begins that lie side by side in a slice:
/// the part of its innermost dimension, for each place in the others.
pub(super) fn starts<'s>(
    a: &'s ArrayRef<'_>,
    spans: &'s [(usize, usize)],
) -> impl Iterator<Item = usize> + 's {
    let inner = spans.len() - 1;
    let runs: usize = spans[..inner].iter().map(|s| s.1).product();
    (0..runs).map(move |r| {
        // The run's place in each outer dimension, from the innermost out.
        let (mut rest, mut at) = (r, spans[inner].0);
        let mut stride = a.dim(inner).map_or(1, |d| d.len as usize);
        for i in (0..inner).rev() {
            let (from, len) = spans[i];
            at += (from + rest % len) * stride;
            rest /= len;
            stride *= a.dim(i).map_or(1, |d| d.len as usize);
        }
        at
    })
}
