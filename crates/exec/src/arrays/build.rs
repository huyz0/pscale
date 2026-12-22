//! `ARRAY[..]`.

use super::call::{Arg, Cx, Sink};
use crate::error::{ExecError, Result, SqlState};
use crate::types::array::{self, ArrayRef, Dim, MAX_DIMS};

/// An array of the arguments, or one whose first dimension runs over them.
pub(super) fn build(
    _: &Cx<'_>,
    nested: bool,
    args: &[Arg<'_>],
    out: &mut Sink<'_, '_>,
) -> Result<bool> {
    let bytes = args.iter().flatten().map(|b| b.len()).sum();
    if nested {
        return stack(args, bytes, out);
    }
    let (writer, data) = out.array(bytes)?;
    args.iter().try_for_each(|a| writer.push(*a, data))?;
    let len = args.len() as i32;
    out.finish(&[Dim { len, lower: 1 }])
}

#[cold]
fn unlike() -> ExecError {
    let message = "multidimensional arrays must have array expressions with matching dimensions";
    ExecError::new(SqlState::ArraySubscriptError, message)
}

/// Arrays of the same dimensions as the parts of one: a null or an empty one
/// is left out, but beside others is an error.
fn stack(args: &[Arg<'_>], bytes: usize, out: &mut Sink<'_, '_>) -> Result<bool> {
    let mut parts = args.iter().flatten().map(|b| ArrayRef::of(b));
    let Some(first) = parts.find(|a| a.len() > 0) else {
        let _ = out.array(0)?;
        return out.finish(&[]);
    };
    let ndim = 1 + first.ndim();
    if ndim > MAX_DIMS {
        return Err(array::too_deep(ndim));
    }
    let mut dims = [Dim { len: 1, lower: 1 }; MAX_DIMS];
    dims[0].len = args.len() as i32;
    for (d, of) in dims[1..].iter_mut().zip(first.dims()) {
        *d = of;
    }
    let dims = &dims[..ndim];
    array::items(dims)?;
    let (writer, data) = out.array(bytes)?;
    for a in args {
        let a = ArrayRef::of(a.ok_or_else(unlike)?);
        if !a.dims().eq(dims[1..].iter().copied()) {
            return Err(unlike());
        }
        writer.extend(&a, 0..a.len(), data)?;
    }
    out.finish(dims)
}
