//! Arrays in keys, in the order of `array_cmp`: element by element, a null last; then the
//! shorter first; then by their dimensions, the lengths of those and their lower bounds.

use pscale_exec::types::array::{self, ArrayRef, Dim, MAX_DIMS};
use pscale_exec::types::{Datum, TypeKind};
use pscale_exec::{ExecError, Result};

use super::{MAX, corrupt, split, too_long};

/// Ends the elements: below every column's marker.
const END: u8 = 0;

/// Appends the array or document of a row that is written.
pub(super) fn push(out: &mut Vec<u8>, value: &Datum) -> Result<()> {
    let bytes = value.bytes().map_or(0, <[u8]>::len);
    super::append(out, value)?;
    match out.len() >= MAX {
        true => Err(too_long(out.len().max(bytes))),
        false => Ok(()),
    }
}

/// Appends an array behind its marker, or what makes the key longer than any stored one.
pub(super) fn append(out: &mut Vec<u8>, b: &[u8]) -> Result<()> {
    let a = ArrayRef::new(b).ok_or_else(corrupt)?;
    for x in a.datums() {
        if out.len() > MAX {
            return Ok(());
        }
        super::append(out, &x)?;
    }
    out.push(END);
    out.push(a.ndim() as u8);
    let int = |v: i32| (v ^ i32::MIN).to_be_bytes();
    a.dims().for_each(|d| out.extend_from_slice(&int(d.len)));
    a.dims().for_each(|d| out.extend_from_slice(&int(d.lower)));
    Ok(())
}

/// Takes an array of `element` off the front of `bytes`, behind its marker.
pub(super) fn take(element: TypeKind, mut bytes: &[u8]) -> Result<(Datum, &[u8])> {
    let mut items = Vec::new();
    while *bytes.first().ok_or_else(corrupt)? != END {
        let (item, rest) = super::take(element, bytes)?;
        items.push(item);
        bytes = rest;
    }
    let ([_, ndim], mut rest) = split::<2>(bytes)?;
    let mut dims = [Dim { len: 0, lower: 1 }; MAX_DIMS];
    let dims = dims.get_mut(..usize::from(ndim)).ok_or_else(corrupt)?;
    let mut int = || -> Result<i32> {
        let (b, more) = split(rest)?;
        rest = more;
        Ok(i32::from_be_bytes(b) ^ i32::MIN)
    };
    for d in dims.iter_mut() {
        d.len = int()?;
    }
    for d in dims.iter_mut() {
        d.lower = int()?;
    }
    if array::items(dims).ok() != Some(items.len()) {
        return Err(corrupt());
    }
    if let ([one], true) = (&*dims, items.is_empty()) {
        return Ok((Datum::Array(array::empty(element, one.lower)), rest));
    }
    let mut items = items.into_iter();
    let each = |_| items.next().ok_or_else(corrupt);
    let bytes = array::build::<ExecError>(element, dims, each)?;
    Ok((Datum::Array(bytes), rest))
}
