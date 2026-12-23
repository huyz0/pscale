//! `LIKE` and `ILIKE` of a text column against a constant pattern.
//!
//! A pattern made only of literal bytes and `%` is matched by searching
//! for its pieces in order (the first anchored at the start, the last at
//! the end), with a SIMD substring search for the middle ones; that is
//! what `MatchText` answers for such a pattern, and it raises nothing. Any
//! other pattern goes through the port of `MatchText` row by row, still
//! without allocating, and raises only for selected rows.

use std::borrow::Cow;

use memchr::memmem::Finder;

use super::Val;
use crate::batch::{Column, Sel, Values};
use crate::error::Result;
use crate::scalar::ops::{self, char_cut, length_excess};
use crate::scalar::text::push_int;
use crate::types::{SqlType, TypeKind};

/// A pattern of literal pieces separated by `%`.
struct Pieces<'p> {
    /// Must start the text.
    first: &'p [u8],
    /// Found in order after `first`.
    middle: Vec<Finder<'p>>,
    /// Must end the text, after the middle ones; `None` when there is no
    /// `%` at all, so `first` is the whole text.
    last: Option<&'p [u8]>,
}

/// The longest pattern that is taken apart, once a batch; longer ones are matched as they are.
const LONGEST: usize = 1 << 10;

/// What is between the `%` of a pattern for `LIKE`, without its escapes. `None` if it has a `_`,
/// ends with an escape of nothing, or is long.
fn literals(p: &[u8]) -> Option<Vec<Vec<u8>>> {
    if p.len() > LONGEST {
        return None;
    }
    let mut all = vec![Vec::new()];
    let mut rest = p.iter();
    while let Some(&b) = rest.next() {
        let c = match b {
            b'_' => return None,
            b'%' => {
                // One `%` after another adds nothing.
                if all.len() == 1 || all.last().is_some_and(|l| !l.is_empty()) {
                    all.push(Vec::new());
                }
                continue;
            }
            b'\\' => *rest.next()?,
            b => b,
        };
        all.last_mut()?.push(c);
    }
    Some(all)
}

impl<'p> Pieces<'p> {
    fn new(literals: &'p [Vec<u8>]) -> Pieces<'p> {
        let mut parts = literals.iter().map(Vec::as_slice);
        let first = parts.next().unwrap_or(&[]);
        let rest: Vec<&[u8]> = parts.collect();
        let Some((&last, middle)) = rest.split_last() else {
            return Pieces {
                first,
                middle: Vec::new(),
                last: None,
            };
        };
        let middle = middle
            .iter()
            .filter(|m| !m.is_empty())
            .map(|m| Finder::new(*m))
            .collect();
        Pieces {
            first,
            middle,
            last: Some(last),
        }
    }

    fn matches(&self, t: &[u8]) -> bool {
        let Some(last) = self.last else {
            return t == self.first;
        };
        if t.len() < self.first.len() + last.len() || !t.starts_with(self.first) {
            return false;
        }
        let mut rest = &t[self.first.len()..t.len() - last.len()];
        for f in &self.middle {
            match f.find(rest) {
                Some(at) => rest = &rest[at + f.needle().len()..],
                None => return false,
            }
        }
        t.ends_with(last)
    }
}

/// Byte equality without a call into `bcmp`: patterns are short, and a
/// libc call per row costs more than the compare.
#[inline]
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// The cheapest test a `%`-only pattern needs.
#[expect(
    clippy::large_enum_variant,
    reason = "built once per batch on the stack; boxing would add an allocation"
)]
enum Matcher<'p> {
    /// `abc`
    Exact(&'p [u8]),
    /// `abc%`
    Prefix(&'p [u8]),
    /// `%abc`
    Suffix(&'p [u8]),
    /// `%abc%`
    Contains(Finder<'p>),
    /// Anything else of literals and `%`.
    Pieces(Pieces<'p>),
}

impl<'p> Matcher<'p> {
    fn new(literals: &'p [Vec<u8>]) -> Matcher<'p> {
        let pieces = Pieces::new(literals);
        match (pieces.first, pieces.middle.len(), pieces.last) {
            (first, 0, None) => Matcher::Exact(first),
            (first, 0, Some(&[])) => Matcher::Prefix(first),
            (&[], 0, Some(last)) => Matcher::Suffix(last),
            (&[], 1, Some(&[])) => Matcher::Contains(pieces.middle[0].clone()),
            _ => Matcher::Pieces(pieces),
        }
    }
}

/// Writes `f(row) != negate` for the selected rows of a byte column.
#[inline]
fn each(
    offsets: &[u32],
    data: &[u8],
    sel: Sel<'_>,
    out: &mut [u8],
    negate: bool,
    f: impl Fn(&[u8]) -> bool,
) {
    match sel {
        Sel::All(_) => {
            for (o, w) in out.iter_mut().zip(offsets.windows(2)) {
                *o = u8::from(f(&data[w[0] as usize..w[1] as usize]) != negate);
            }
        }
        Sel::Some(s) => {
            for &i in s {
                let i = i as usize;
                out[i] = u8::from(f(&data[offsets[i] as usize..offsets[i + 1] as usize]) != negate);
            }
        }
    }
}

/// `c LIKE p` (`ci` for ILIKE, `negate` for NOT): one byte per physical
/// row, rows outside `sel` left 0.
pub(super) fn like(
    c: &Column,
    p: &[u8],
    ci: bool,
    negate: bool,
    n: usize,
    sel: Sel<'_>,
) -> Result<Val<'static>> {
    let Values::Bytes { offsets, data } = &c.values else {
        unreachable!("LIKE of {:?}", c.ty)
    };
    let row = |i: usize| &data[offsets[i] as usize..offsets[i + 1] as usize];
    let mut out = vec![0u8; n];
    let literals = if ci { None } else { literals(p) };
    match literals.as_deref().map(Matcher::new) {
        // One loop per matcher kind, so the test inlines into it.
        Some(Matcher::Exact(x)) => each(offsets, data, sel, &mut out, negate, |t| same(t, x)),
        Some(Matcher::Prefix(x)) => each(offsets, data, sel, &mut out, negate, |t| {
            t.len() >= x.len() && same(&t[..x.len()], x)
        }),
        Some(Matcher::Suffix(x)) => each(offsets, data, sel, &mut out, negate, |t| {
            t.len() >= x.len() && same(&t[t.len() - x.len()..], x)
        }),
        Some(Matcher::Contains(f)) => each(offsets, data, sel, &mut out, negate, |t| {
            f.find(t).is_some()
        }),
        Some(Matcher::Pieces(p)) => each(offsets, data, sel, &mut out, negate, |t| p.matches(t)),
        None => {
            let mut res = Ok(());
            sel.for_each(|i| {
                if res.is_ok() && c.is_valid(i) {
                    match ops::like(row(i), p, ci) {
                        Ok(m) => out[i] = u8::from(m != negate),
                        Err(e) => res = Err(e),
                    }
                }
            });
            res?;
        }
    }
    Ok(Val::Col(Cow::Owned(Column {
        ty: SqlType::BOOL,
        values: Values::Bool(out),
        validity: c.validity.clone(),
        charge: None,
    })))
}

/// A `text` or `varchar` column to `varchar(n)`: `CAST` cuts after `n`
/// characters; an assignment (`assign`) raises `22001` instead where a
/// selected row has a non-space past them. `None` for other inputs.
pub(super) fn to_varchar(
    c: &Column,
    to: SqlType,
    assign: bool,
    n: usize,
    sel: Sel<'_>,
) -> Result<Option<Val<'static>>> {
    if !matches!(
        c.ty.kind,
        TypeKind::Text | TypeKind::Varchar | TypeKind::Name
    ) {
        return Ok(None);
    }
    // How much of a value is left, if not all.
    let cut = |b: &[u8]| match to.max_chars() {
        Some(max) => char_cut(b, max),
        None => Some(crate::scalar::name::cut(b)).filter(|n| *n < b.len()),
    };
    let Values::Bytes { data: src, .. } = &c.values else {
        return Ok(None);
    };
    let mut clip = false;
    let mut res = Ok(());
    sel.for_each(|i| {
        if res.is_ok() && c.is_valid(i) {
            let b = c.values.bytes(i);
            match if assign && to.kind != TypeKind::Name {
                length_excess(b, to)
            } else {
                Ok(cut(b))
            } {
                Ok(cut) => clip |= cut.is_some(),
                Err(e) => res = Err(e),
            }
        }
    });
    res?;
    let values = if clip {
        // The assignment's cut, where it passed, is the cast's.
        let mut offsets = Vec::with_capacity(n + 1);
        offsets.push(0u32);
        let mut data = Vec::with_capacity(src.len());
        for i in 0..n {
            let b = c.values.bytes(i);
            data.extend_from_slice(&b[..cut(b).unwrap_or(b.len())]);
            offsets.push(crate::batch::offset(data.len())?);
        }
        Values::Bytes { offsets, data }
    } else {
        c.values.clone()
    };
    Ok(Some(Val::Col(Cow::Owned(Column {
        ty: to,
        values,
        validity: c.validity.clone(),
        charge: None,
    }))))
}

/// An integer or `oid` column cast to `text`: digits written straight into the
/// result's byte buffer, no allocation per row. `None` for other kinds.
pub(super) fn int_to_text(c: &Column, n: usize) -> Result<Option<Val<'static>>> {
    if !c.ty.kind.is_integer() && c.ty.kind != TypeKind::Oid {
        return Ok(None); // dates and timestamps share the integer layouts
    }
    let values = match &c.values {
        Values::I16(v) => ints_to_bytes(&v[..n], c)?,
        Values::I32(v) => ints_to_bytes(&v[..n], c)?,
        Values::I64(v) => ints_to_bytes(&v[..n], c)?,
        _ => return Ok(None),
    };
    Ok(Some(Val::Col(Cow::Owned(Column {
        ty: SqlType::TEXT,
        values,
        validity: c.validity.clone(),
        charge: None,
    }))))
}

fn ints_to_bytes<T: Copy + Into<i64>>(v: &[T], c: &Column) -> Result<Values> {
    let mut offsets = Vec::with_capacity(v.len() + 1);
    offsets.push(0u32);
    let mut data = Vec::with_capacity(v.len() * 8);
    for (i, &x) in v.iter().enumerate() {
        if c.is_valid(i) {
            push_int(&mut data, x.into());
        }
        offsets.push(crate::batch::offset(data.len())?);
    }
    Ok(Values::Bytes { offsets, data })
}
