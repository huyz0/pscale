//! Functions that give an array made of others' elements.

use super::call::{Arg, Cx, Sink, array, int};
use super::find::matches;
use super::slice::cut;
use crate::error::{ExecError, Result, SqlState};
use crate::types::array::{self, ArrayRef, Dim, MAX_DIMS};

/// `array_append`, or `array_prepend` where `first`: `item` beside the
/// elements of `a`, whose first subscript stays.
pub(super) fn add(first: bool, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    let (a, item) = if first {
        (args[1], args[0])
    } else {
        (args[0], args[1])
    };
    let a = a.map(ArrayRef::of);
    if a.is_some_and(|a| a.ndim() > 1) {
        let message = "argument must be empty or one-dimensional array";
        return Err(ExecError::new(SqlState::DataException, message));
    }
    let d = a.and_then(|a| a.dim(0)).unwrap_or(Dim { len: 0, lower: 1 });
    if first && d.lower == i32::MIN {
        let message = "integer out of range";
        return Err(ExecError::new(SqlState::NumericValueOutOfRange, message));
    }
    let dims = [Dim {
        len: d.len + 1,
        ..d
    }];
    // One in front of the first is where the subscripts would begin, if they
    // did not keep their start.
    array::items(&[Dim {
        lower: d.lower - i32::from(first),
        ..dims[0]
    }])?;
    let room = args.iter().flatten().map(|b| b.len()).sum();
    let (writer, data) = out.array(room)?;
    if first {
        writer.push(item, data)?;
    }
    if let Some(a) = a {
        writer.extend(&a, 0..a.len(), data)?;
    }
    if !first {
        writer.push(item, data)?;
    }
    out.finish(&dims)
}

#[cold]
fn unlike(detail: String) -> ExecError {
    let message = "cannot concatenate incompatible arrays";
    ExecError::new(SqlState::ArraySubscriptError, message).with_detail(detail)
}

/// `array_cat`: one array behind the other, or as one more row of it.
pub(super) fn concat(_: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    let (x, y) = match (args[0], args[1]) {
        (None, None) => return Ok(false),
        (Some(a), None) | (None, Some(a)) => return out.give(a),
        (Some(x), Some(y)) => (x, y),
    };
    let (a, b) = (ArrayRef::of(x), ArrayRef::of(y));
    if a.ndim() == 0 && b.ndim() > 0 {
        return out.give(y);
    }
    if b.ndim() == 0 {
        return out.give(x);
    }
    if a.ndim().abs_diff(b.ndim()) > 1 {
        return Err(unlike(format!(
            "Arrays of {} and {} dimensions are not compatible for concatenation.",
            a.ndim(),
            b.ndim()
        )));
    }
    let mut dims = [Dim { len: 0, lower: 1 }; MAX_DIMS];
    // The dimensions of the deeper one, and those its rows must share.
    let deep = if a.ndim() < b.ndim() { &b } else { &a };
    dims.iter_mut().zip(deep.dims()).for_each(|(d, of)| *d = of);
    let dims = &mut dims[..deep.ndim()];
    let row = |i: usize| dims.get(i + 1).copied();
    let (fits, what) = if a.ndim() == b.ndim() {
        (
            (1..b.ndim()).all(|i| b.dim(i) == a.dim(i)),
            "element dimensions",
        )
    } else {
        let other = if a.ndim() < b.ndim() { &a } else { &b };
        (
            (0..other.ndim()).all(|i| other.dim(i) == row(i)),
            "dimensions",
        )
    };
    if !fits {
        return Err(unlike(format!(
            "Arrays with differing {what} are not compatible for concatenation."
        )));
    }
    let more = match a.ndim() == b.ndim() {
        true => b.dim(0).map_or(0, |d| d.len),
        false => 1,
    };
    let len = dims[0].len.checked_add(more);
    dims[0].len = len.ok_or_else(|| array::too_large(array::MAX_ITEMS))?;
    array::items(dims)?;
    let (writer, data) = out.array(x.len() + y.len())?;
    writer.extend(&a, 0..a.len(), data)?;
    writer.extend(&b, 0..b.len(), data)?;
    out.finish(dims)
}

/// `array_remove`.
pub(super) fn remove(_: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    let Some(bytes) = args[0] else {
        return Ok(false);
    };
    let a = ArrayRef::of(bytes);
    let Some(d) = a.dim(0) else {
        return out.give(bytes);
    };
    if a.ndim() > 1 {
        let message = "removing elements from multidimensional arrays is not supported";
        return Err(ExecError::new(SqlState::FeatureNotSupported, message));
    }
    let (writer, data) = out.array(bytes.len())?;
    let mut from = 0;
    for i in matches(a, args[1], 0)? {
        writer.extend(&a, from..i, data)?;
        from = i + 1;
    }
    writer.extend(&a, from..a.len(), data)?;
    let len = writer.len() as i32;
    out.finish(&[Dim { len, ..d }])
}

/// `array_replace`.
pub(super) fn replace(_: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    let Some(bytes) = args[0] else {
        return Ok(false);
    };
    let a = ArrayRef::of(bytes);
    let mut dims = [Dim { len: 0, lower: 1 }; MAX_DIMS];
    dims.iter_mut().zip(a.dims()).for_each(|(d, of)| *d = of);
    if a.len() == 0 {
        return out.give(bytes);
    }
    let longer = args[2].map_or(0, <[u8]>::len);
    let count = matches(a, args[1], 0)?.count();
    let (writer, data) = out.array(bytes.len() + count.saturating_mul(longer))?;
    let mut from = 0;
    for i in matches(a, args[1], 0)? {
        writer.extend(&a, from..i, data)?;
        writer.push(args[2], data)?;
        from = i + 1;
    }
    writer.extend(&a, from..a.len(), data)?;
    out.finish(&dims[..a.ndim()])
}

/// The `integer`s of an argument of `array_fill`.
fn ints(a: &ArrayRef<'_>) -> Result<Vec<i32>> {
    if a.ndim() > 1 {
        let detail = "Dimension array must be one dimensional.";
        return Err(wrong_subscripts(detail));
    }
    if a.has_nulls() {
        let message = "dimension values cannot be null";
        return Err(ExecError::new(SqlState::NullValueNotAllowed, message));
    }
    Ok((0..a.len()).map(|i| int(a.item(i))).collect())
}

fn wrong_subscripts(detail: &str) -> ExecError {
    let message = "wrong number of array subscripts";
    ExecError::new(SqlState::ArraySubscriptError, message).with_detail(detail)
}

/// `array_fill`: an array of these dimensions, each element the same.
pub(super) fn fill(_: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    let (Some(lengths), true) = (args[1], args.get(2).is_none_or(Option::is_some)) else {
        let message = "dimension array or low bound array cannot be null";
        return Err(ExecError::new(SqlState::NullValueNotAllowed, message));
    };
    let lengths = ints(&ArrayRef::of(lengths))?;
    if lengths.len() > MAX_DIMS {
        return Err(array::too_deep(lengths.len()));
    }
    let lowers = match args.get(2) {
        Some(l) => ints(&array(*l))?,
        None => vec![1; lengths.len()],
    };
    if lowers.len() != lengths.len() {
        let detail = "Low bound array has different size than dimensions array.";
        return Err(wrong_subscripts(detail));
    }
    let dims = lengths.iter().zip(lowers);
    let dims: Vec<Dim> = dims.map(|(&len, lower)| Dim { len, lower }).collect();
    let n = array::items(&dims)?;
    // A null takes no more than its place.
    let each = args[0].map_or(18, <[u8]>::len) + 4;
    let (writer, data) = out.array(n.saturating_mul(each))?;
    (0..n).try_for_each(|_| writer.push(args[0], data))?;
    out.finish(&dims)
}

/// `trim_array`: all but the last elements.
pub(super) fn trim(_: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    let (a, n) = (array(args[0]), int(args[1]));
    let d = a.dim(0).unwrap_or(Dim { len: 0, lower: 1 });
    if !(0..=d.len).contains(&n) {
        let len = d.len;
        let message = format!("number of elements to trim must be between 0 and {len}");
        return Err(ExecError::new(SqlState::ArraySubscriptError, message));
    }
    // Trimmed of all, the last subscript is before the first.
    let upper = i64::from(d.lower) + i64::from(d.len - n) - 1;
    match i32::try_from(upper) {
        Ok(upper) => cut(&a, &[(None, Some(upper))], out),
        Err(_) => cut(&a, &[(Some(1), Some(0))], out),
    }
}

/// `array_shuffle`, or `array_sample` of `n`: the rows of the first dimension
/// in an order drawn from the session's seed.
fn drawn(cx: &Cx<'_>, a: &ArrayRef<'_>, n: Option<i32>, out: &mut Sink<'_, '_>) -> Result<bool> {
    let d = a.dim(0).unwrap_or(Dim { len: 0, lower: 1 });
    let count = n.unwrap_or(d.len) as usize;
    let Some(session) = cx.env.session else {
        return Err(ExecError::unsupported(
            "a volatile function outside a session",
        ));
    };
    let rows = d.len as usize;
    let _held = out.out.beside(rows * size_of::<u32>())?;
    let mut order: Vec<u32> = (0..rows as u32).collect();
    session.draw(|p| {
        for i in 0..count {
            let j = i + p.up_to((rows - 1 - i) as u64) as usize;
            order.swap(i, j);
        }
        Ok(())
    })?;
    let mut dims = [Dim { len: 0, lower: 1 }; MAX_DIMS];
    dims.iter_mut().zip(a.dims()).for_each(|(d, of)| *d = of);
    dims[0].len = count as i32;
    if n.is_some() {
        dims[0].lower = 1;
    }
    let each = a.len() / rows.max(1);
    let (writer, data) = out.array(0)?;
    for &r in &order[..count] {
        let from = r as usize * each;
        writer.extend(a, from..from + each, data)?;
    }
    out.finish(&dims[..a.ndim()])
}

pub(super) fn shuffle(cx: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    let a = array(args[0]);
    if a.dim(0).is_none_or(|d| d.len < 2) {
        return out.give(args[0].unwrap_or_default());
    }
    drawn(cx, &a, None, out)
}

pub(super) fn sample(cx: &Cx<'_>, args: &[Arg<'_>], out: &mut Sink<'_, '_>) -> Result<bool> {
    let (a, n) = (array(args[0]), int(args[1]));
    let most = a.dim(0).map_or(0, |d| d.len);
    if !(0..=most).contains(&n) {
        let message = format!("sample size must be between 0 and {most}");
        return Err(ExecError::new(SqlState::InvalidParameterValue, message));
    }
    drawn(cx, &a, Some(n), out)
}
