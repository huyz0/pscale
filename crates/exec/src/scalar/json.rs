//! JSON as text: read, checked, turned into `jsonb` and back.

pub(crate) mod get;
mod lex;
pub(crate) mod make;
mod parse;
pub(crate) mod parts;
mod print;
#[cfg(test)]
mod tests;

pub(crate) use parse::{change_strings, check, strip_nulls, to_jsonb, too_deep};
pub(crate) use print::{print, print_scalar, print_string};

use super::jsonpath::{self, Path};
use crate::error::Result;
use crate::func::kernel::{LONGEST, Out, one};
use crate::memory::MemoryBudget;
use crate::types::jsonb::{Builder, JsonbRef};
use crate::types::{Datum, TypeKind};

/// `jsonb_in`.
pub fn jsonb_in(text: &str, budget: Option<&MemoryBudget>) -> Result<Datum> {
    let mut builder = Builder::new(budget);
    to_jsonb(text.as_bytes(), &mut builder)?;
    one(TypeKind::Jsonb, budget, |out| builder.finish(out))
}

/// `jsonb_out` of a document's bytes, appended to `to`. A document's text may
/// be a thousand times as long as the document, as that of numbers with many
/// digits after the point is, so it is counted while it is written.
pub fn jsonb_out(b: &[u8], budget: Option<&MemoryBudget>, to: &mut String) -> Result<()> {
    let mut out = Out::new(budget);
    print(JsonbRef::of(b), false, &mut out)?;
    to.push_str(&String::from_utf8_lossy(out.written()));
    Ok(())
}

/// Appends the beginning of a document as text, or all of it, if that is no
/// more than about `most` bytes.
pub fn output(b: &[u8], most: usize, to: &mut String) {
    let mut out = Out::new(None).at_most(most.min(LONGEST));
    // What does not fit is left out, as said.
    let _ = print(JsonbRef::of(b), false, &mut out);
    to.push_str(&String::from_utf8_lossy(out.written()));
}

/// Writes values of `jsonb` or `jsonpath` as text, each behind `before`, and
/// notes where each ends; an empty row is a null.
pub(crate) fn documents<'x>(
    kind: TypeKind,
    rows: impl Iterator<Item = &'x [u8]>,
    before: &[u8],
    ends: &mut Vec<u32>,
    out: &mut Out<'_>,
) -> Result<()> {
    let mut path = Path::default();
    for b in rows {
        out.begin();
        if !b.is_empty() {
            out.put(before)?;
            match kind {
                TypeKind::JsonPath => jsonpath::print(b, &mut path, out)?,
                _ => print(JsonbRef::of(b), false, out)?,
            }
        }
        ends.push(out.end()?);
    }
    Ok(())
}
