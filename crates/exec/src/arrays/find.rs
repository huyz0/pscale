//! What is asked of an array: its shape, where an element is, and how its
//! elements compare with another's.

use std::cmp::Ordering;

use super::call::{Arg, Cx, Sink, array, int};
use crate::error::{ExecError, Result, SqlState};
use crate::scalar::search;
use crate::types::TypeKind;
use crate::types::array::{ArrayRef, Dim, compare as array_order};
use crate::types::jsonb;
use crate::types::packed::{self, le, with_cmp};

/// What a type lacks that has no comparison.
const EQUALITY: &str = "an equality operator";
const COMPARISON: &str = "a comparison function";

/// The dimension that the second argument names, the first being 1.
fn dim(args: &[Arg<'_>]) -> Option<Dim> {
    let i = usize::try_from(int(args[1])).ok()?.checked_sub(1)?;
    array(args[0]).dim(i)
}

pub(super) fn length(_: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    out.int(dim(args).map(|d| d.len))
}

pub(super) fn lower(_: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    out.int(dim(args).map(|d| d.lower))
}

pub(super) fn upper(_: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    out.int(dim(args).map(Dim::upper))
}

pub(super) fn ndims(_: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    let n = array(args[0]).ndim();
    out.int((n > 0).then_some(n as i32))
}

pub(super) fn cardinality(_: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    out.int(Some(array(args[0]).len() as i32))
}

/// `array_dims`: `[1:2][1:3]`.
pub(super) fn dims(_: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    let a = array(args[0]);
    for d in a.dims() {
        out.give(format!("[{}:{}]", d.lower, d.upper()).as_bytes())?;
    }
    Ok(a.ndim() > 0)
}

/// `btarraycmp`.
pub(super) fn compare(_: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    let [Some(a), Some(b)] = args else {
        return Ok(false);
    };
    ArrayRef::of(a).element().need(COMPARISON)?;
    out.int(Some(array_order(a, b) as i32))
}

/// The greater of two arrays, or the less if `greater` is false.
pub(super) fn pick(greater: bool, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    let [Some(a), Some(b)] = args else {
        return Ok(false);
    };
    ArrayRef::of(a).element().need(COMPARISON)?;
    let o = array_order(a, b);
    // `array_larger` gives its second argument on a tie, and so does
    // `array_smaller`.
    let wins = if greater {
        Ordering::Greater
    } else {
        Ordering::Less
    };
    out.give(if o == wins { a } else { b })
}

/// The elements of `a`, from the `from`th on, that equal `item`, or that are
/// null if it is.
pub(super) fn matches<'a>(
    a: ArrayRef<'a>,
    item: Arg<'a>,
    from: usize,
) -> Result<impl Iterator<Item = usize> + 'a> {
    let same = same(a.element())?;
    Ok((from..a.len()).filter(move |&i| match (a.item(i), item) {
        (None, None) => true,
        (Some(x), Some(y)) => same(x, y),
        _ => false,
    }))
}

/// A test of two packed values.
type Same = fn(&[u8], &[u8]) -> bool;

/// What tells whether two packed values of a kind are equal.
pub(super) fn same(kind: TypeKind) -> Result<Same> {
    kind.need(EQUALITY)?;
    if packed::is_bytewise(kind) {
        return Ok(match packed::width(kind) {
            Some(1) => |x, y| x[0] == y[0],
            Some(2) => |x, y| le::<2>(x) == le(y),
            Some(4) => |x, y| le::<4>(x) == le(y),
            Some(8) => |x, y| le::<8>(x) == le(y),
            _ => |x, y| x == y,
        });
    }
    Ok(match kind {
        TypeKind::Float4 => |x, y| packed::compare::float4(x, y).is_eq(),
        TypeKind::Float8 => |x, y| packed::compare::float8(x, y).is_eq(),
        TypeKind::Numeric => |x, y| packed::compare::numeric(x, y).is_eq(),
        TypeKind::Interval => |x, y| packed::compare::interval(x, y).is_eq(),
        TypeKind::Jsonb => jsonb::equal,
        TypeKind::Vector => |x, y| packed::compare::vector(x, y).is_eq(),
        TypeKind::Tsquery => |x, y| search::equal(TypeKind::Tsquery, x, y),
        TypeKind::Bpchar => |x, y| packed::compare::bpchar(x, y).is_eq(),
        TypeKind::Record => |x, y| crate::types::record::compare(x, y).is_eq(),
        _ => unreachable!("arrays of {kind:?} have no elements to compare"),
    })
}

/// `0A000`: a search in more than one dimension.
fn searched(a: &ArrayRef<'_>) -> Result<()> {
    if a.ndim() <= 1 {
        return Ok(());
    }
    let message = "searching for elements in multidimensional arrays is not supported";
    Err(ExecError::new(SqlState::FeatureNotSupported, message))
}

/// `array_position`: the subscript of the first element that is equal.
pub(super) fn position(_: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    let Some(a) = args[0].map(ArrayRef::of) else {
        return Ok(false);
    };
    searched(&a)?;
    let Some(d) = a.dim(0) else {
        return Ok(false);
    };
    if args[1].is_none() && !a.has_nulls() {
        return Ok(false);
    }
    let from = match args.get(2) {
        Some(None) => {
            let message = "initial position must not be null";
            return Err(ExecError::new(SqlState::NullValueNotAllowed, message));
        }
        Some(start) => i64::from(int(*start)) - i64::from(d.lower),
        None => 0,
    };
    let from = usize::try_from(from).unwrap_or(0);
    let found = matches(a, args[1], from)?.next();
    out.int(found.map(|i| d.lower + i as i32))
}

/// `array_positions`: the subscripts of all that are.
pub(super) fn positions(_: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    let Some(a) = args[0].map(ArrayRef::of) else {
        return Ok(false);
    };
    searched(&a)?;
    let lower = a.dim(0).map_or(1, |d| d.lower);
    let (writer, data) = out.array(0)?;
    for i in matches(a, args[1], 0)? {
        let at = lower + i as i32;
        writer.push(Some(&at.to_le_bytes()), data)?;
    }
    let len = writer.len() as i32;
    out.finish(&[Dim { len, lower: 1 }])
}

/// Whether every element of `a` equals one of `b`, or, unless `all`, any
/// does. Nulls equal nothing (`array_contain_compare`).
fn within(a: &ArrayRef<'_>, b: &ArrayRef<'_>, all: bool) -> Result<bool> {
    let same = same(a.element())?;
    Ok(match packed::width(a.element()) {
        Some(4) if a.element() != TypeKind::Float4 => among::<4>(a, b, all),
        Some(8) if a.element() != TypeKind::Float8 => among::<8>(a, b, all),
        _ => among_by(a, b, all, same),
    })
}

/// [`within`] for elements of `W` bytes that are equal if those are.
fn among<const W: usize>(a: &ArrayRef<'_>, b: &ArrayRef<'_>, all: bool) -> bool {
    if a.has_nulls() || b.has_nulls() {
        return among_by(a, b, all, |x, y| le::<W>(x) == le(y));
    }
    let (a, b) = (a.fixed::<W>(), b.fixed::<W>());
    match all {
        true => a.iter().all(|x| b.contains(x)),
        false => a.iter().any(|x| b.contains(x)),
    }
}

fn among_by(
    a: &ArrayRef<'_>,
    b: &ArrayRef<'_>,
    all: bool,
    same: impl Fn(&[u8], &[u8]) -> bool,
) -> bool {
    let known = |x: &[u8]| (0..b.len()).any(|j| b.item(j).is_some_and(|y| same(x, y)));
    let mut found = (0..a.len()).map(|i| a.item(i).is_some_and(known));
    if all {
        found.all(|f| f)
    } else {
        found.any(|f| f)
    }
}

/// `@>`.
pub(super) fn contains(_: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    out.bool(within(&array(args[1]), &array(args[0]), true)?)
}

/// `<@`.
pub(super) fn contained(_: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    out.bool(within(&array(args[0]), &array(args[1]), true)?)
}

/// `&&`.
pub(super) fn overlap(_: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    out.bool(within(&array(args[0]), &array(args[1]), false)?)
}

/// `width_bucket` over the lower bounds of buckets in order: how many of
/// them are at or below the value.
pub(super) fn bucket(_: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    let (x, a) = (args[0].unwrap_or_default(), array(args[1]));
    if a.ndim() > 1 {
        let message = "thresholds must be one-dimensional array";
        return Err(ExecError::new(SqlState::ArraySubscriptError, message));
    }
    if a.has_nulls() {
        let message = "thresholds array must not contain NULLs";
        return Err(ExecError::new(SqlState::NullValueNotAllowed, message));
    }
    a.element().need(COMPARISON)?;
    let (mut left, mut right) = (0, a.len());
    with_cmp!(a.element(), |cmp| while left < right {
        let mid = (left + right) / 2;
        match cmp(x, a.raw(mid)).is_lt() {
            true => right = mid,
            false => left = mid + 1,
        }
    });
    out.int(Some(left as i32))
}
