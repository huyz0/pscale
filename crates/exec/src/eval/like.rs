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
use crate::scalar::ops;
use crate::types::SqlType;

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
        if t.len() < self.first.len() + last.len() || !same(&t[..self.first.len()], self.first) {
            return false;
        }
        let mut rest = &t[self.first.len()..t.len() - last.len()];
        for f in &self.middle {
            match f.find(rest) {
                Some(at) => rest = &rest[at + f.needle().len()..],
                None => return false,
            }
        }
        last.is_empty() || t.ends_with(last)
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

/// [`each`] for a pattern that a row must have `needle` for: all of the rows' bytes are searched at
/// once, so that rows without it cost no call each, and `f` is asked of those that have it.
fn each_with(
    needle: &Finder<'_>,
    offsets: &[u32],
    data: &[u8],
    out: &mut [u8],
    negate: bool,
    f: impl Fn(&[u8]) -> bool,
) {
    out.fill(u8::from(negate));
    let len = needle.needle().len();
    let (mut row, mut from) = (0, offsets[0] as usize);
    while let Some(at) = needle.find(&data[from..offsets[out.len()] as usize]) {
        let at = from + at;
        while offsets[row + 1] as usize <= at {
            row += 1;
        }
        let (start, end) = (offsets[row] as usize, offsets[row + 1] as usize);
        if at + len > end {
            // It ends in a later row.
            from = at + 1;
            continue;
        }
        out[row] = u8::from(f(&data[start..end]) != negate);
        from = end;
    }
}

/// The most bytes that `ILIKE` puts in lower case at once.
const FOLDED: usize = 1 << 20;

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
    // `ILIKE` is `LIKE` of both in lower case, unless few of the rows are asked for.
    let folds = ci && sel.len() * 2 >= n && data.len() <= FOLDED;
    let (mut lower, mut folded) = (Vec::new(), Vec::new());
    let (p, data, ci) = if folds {
        lower.extend(data.iter().map(u8::to_ascii_lowercase));
        folded.extend(p.iter().map(u8::to_ascii_lowercase));
        (&folded[..], &lower, false)
    } else {
        (p, data, ci)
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
        Some(Matcher::Contains(f)) => match sel {
            Sel::All(_) => each_with(&f, offsets, data, &mut out, negate, |_| true),
            _ => each(offsets, data, sel, &mut out, negate, |t| {
                f.find(t).is_some()
            }),
        },
        Some(Matcher::Pieces(p)) if matches!(sel, Sel::All(_)) && !p.middle.is_empty() => {
            each_with(&p.middle[0], offsets, data, &mut out, negate, |t| {
                p.matches(t)
            });
        }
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
