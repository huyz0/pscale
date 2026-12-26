//! Postgres's sort order over columns, and a stable sort of row numbers
//! under it.
//!
//! The first key, or as much of it as fits, is turned into a `u64` whose
//! unsigned order is Postgres's order for its type; the rows are sorted
//! on `(key, row number)`, which is stable because row numbers are
//! distinct, and runs of equal first keys are then sorted with the
//! comparator on the rest of the keys, or on all if a part of the first
//! was left out. A `jsonb` or an array as the first key uses the comparator throughout.

#[path = "order_numeric.rs"]
mod numeric_keys;

pub(super) use numeric_keys::Sizes;

use std::cmp::Ordering;

use crate::batch::{Column, Values};
use crate::plan::SortKey;
use crate::scalar::bits::Bits;
use crate::scalar::numeric;
use crate::scalar::search;
use crate::types::{TypeKind, float8_cmp};

/// One sort key: its column and direction.
pub(super) type Key<'a> = (&'a Column, &'a SortKey);

/// A row's first key as a `u64`, and its number.
pub(super) type Pair = (u64, u32);

/// Postgres's order for one key between row `a` of `x` and row `b` of `y`:
/// nulls where `nulls_first` puts them, `DESC` reversing only the non-null
/// order; floats with NaN above every number and `-0 = 0`; strings
/// bytewise (the `C` collation).
pub(super) fn compare_at(x: &Column, a: usize, y: &Column, b: usize, k: &SortKey) -> Ordering {
    match (x.is_valid(a), y.is_valid(b)) {
        (false, false) => return Ordering::Equal,
        (false, true) => {
            return if k.nulls_first {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        }
        (true, false) => {
            return if k.nulls_first {
                Ordering::Greater
            } else {
                Ordering::Less
            };
        }
        (true, true) => {}
    }
    let o = match (&x.values, &y.values) {
        (Values::Bool(v), Values::Bool(w)) => v[a].cmp(&w[b]),
        (Values::I16(v), Values::I16(w)) => v[a].cmp(&w[b]),
        (Values::I32(v), Values::I32(w)) => v[a].cmp(&w[b]),
        (Values::I64(v), Values::I64(w)) => v[a].cmp(&w[b]),
        (Values::U128(v), Values::U128(w)) => v[a].cmp(&w[b]),
        (Values::Interval(v), Values::Interval(w)) => v[a].span().cmp(&w[b].span()),
        (Values::F32(v), Values::F32(w)) => float8_cmp(v[a].into(), w[b].into()),
        (Values::F64(v), Values::F64(w)) => float8_cmp(v[a], w[b]),
        (Values::Numeric(v), Values::Numeric(w)) => numeric::cmp(v[a], w[b]),
        _ => x.compare_bytes(a, y, b),
    };
    if k.descending { o.reverse() } else { o }
}

/// All keys, most significant first, between rows `a` and `b` of the same
/// columns.
pub(super) fn compare_rows(keys: &[Key<'_>], a: usize, b: usize) -> Ordering {
    for (c, k) in keys {
        let o = compare_at(c, a, c, b, k);
        if o != Ordering::Equal {
            return o;
        }
    }
    Ordering::Equal
}

/// A float's bits so that they order unsigned: `-0` is `0` and every NaN
/// one NaN above `+inf`; then the IEEE bits order as sign-magnitude.
#[inline]
fn float_key(x: f64) -> u64 {
    const SIGN: u64 = 1 << 63;
    let x = if x == 0.0 {
        0.0
    } else if x.is_nan() {
        f64::NAN
    } else {
        x
    };
    let b = x.to_bits();
    if b & SIGN != 0 { !b } else { b | SIGN }
}

/// What the `u64` of a value says about its order.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Normal {
    /// Nothing: its type has none.
    None,
    /// The order of two that differ.
    Prefix,
    /// The order, and that two are equal.
    Whole,
}

/// The first eight bytes of a string, zeros behind a shorter one: they order as it
/// does, unless they are equal.
#[inline]
fn string_key(b: &[u8]) -> u64 {
    match b.first_chunk::<8>() {
        Some(first) => u64::from_be_bytes(*first),
        None => {
            let mut first = [0; 8];
            first[..b.len()].copy_from_slice(b);
            u64::from_be_bytes(first)
        }
    }
}

/// Fills `out` with a `u64` for each of `rows`, whose unsigned order is the
/// values' order.
pub(super) fn normalized(
    c: &Column,
    n: usize,
    descending: bool,
    out: &mut Vec<Pair>,
    rows: &[u32],
) -> Normal {
    const SIGN: u64 = 1 << 63;
    let flip = if descending { u64::MAX } else { 0 };
    macro_rules! fill {
        ($v:expr, |$x:ident| $f:expr) => {{
            let v = &$v[..n];
            out.extend(rows.iter().map(|&i| {
                let $x = v[i as usize];
                (($f) ^ flip, i)
            }));
        }};
    }
    match &c.values {
        Values::Bool(v) => fill!(v, |x| u64::from(x)),
        Values::I16(v) => fill!(v, |x| (i64::from(x) as u64) ^ SIGN),
        Values::I32(v) => fill!(v, |x| (i64::from(x) as u64) ^ SIGN),
        Values::I64(v) => fill!(v, |x| (x as u64) ^ SIGN),
        Values::F32(v) => fill!(v, |x| float_key(x.into())),
        Values::F64(v) => fill!(v, |x| float_key(x)),
        Values::U128(v) => {
            fill!(v, |x| (x >> 64) as u64);
            return Normal::Prefix;
        }
        Values::Bytes { .. } if matches!(c.ty.kind, TypeKind::Bit | TypeKind::Varbit) => {
            out.extend(rows.iter().map(|&i| {
                let bits = Bits::of(c.values.bytes(i as usize));
                (string_key(bits.data) ^ flip, i)
            }));
            return Normal::Prefix;
        }
        Values::Bytes { .. }
            if !c.ty.kind.is_array()
                && c.ty.kind.vector_element().is_none()
                && !matches!(
                    c.ty.kind,
                    TypeKind::Jsonb | TypeKind::Vector | TypeKind::Record
                )
                && !search::is(c.ty.kind) =>
        {
            let mut longest = 0;
            out.extend(rows.iter().map(|&i| {
                let b = c.key_bytes(i as usize);
                longest = longest.max(b.len());
                (string_key(b) ^ flip, i)
            }));
            // No text has a zero that could be taken for its end.
            if longest > 8 || c.ty.kind == TypeKind::Bytea {
                return Normal::Prefix;
            }
        }
        Values::Numeric(v) => return numeric_keys::keys(v, rows, flip, out),
        Values::Interval(v) => {
            // A span past 292,000 years is compared as it is.
            const ENDS: [i128; 2] = [i64::MIN as i128, i64::MAX as i128];
            fill!(v, |x| (x.span().clamp(ENDS[0], ENDS[1]) as u64) ^ SIGN);
            return Normal::Prefix;
        }
        _ => return Normal::None,
    }
    Normal::Whole
}

/// [`normalized`] for a part of the rows, whose `u64`s are compared with those of other parts:
/// of numerics, `sizes` are those of all.
pub(super) fn normalized_part(
    c: &Column,
    n: usize,
    descending: bool,
    out: &mut Vec<Pair>,
    rows: &[u32],
    sizes: Sizes,
) -> Normal {
    let flip = if descending { u64::MAX } else { 0 };
    match &c.values {
        Values::Numeric(v) => numeric_keys::keys_in(v, rows, flip, out, sizes),
        _ => normalized(c, n, descending, out, rows),
    }
}

/// Fills `order` with the row numbers `0..n` in stable sorted order under
/// `keys`; `scratch` is reused between calls.
pub(super) fn sort_rows(
    keys: &[Key<'_>],
    n: usize,
    order: &mut Vec<u32>,
    scratch: &mut Vec<(u64, u32)>,
) {
    order.clear();
    let Some(&(first, k0)) = keys.first() else {
        order.extend(0..n as u32);
        return;
    };
    // Nulls of the first key, kept in row order, go first or last.
    let mut nulls: Vec<u32> = Vec::new();
    let mut valid: Vec<u32> = Vec::with_capacity(n);
    match &first.validity {
        None => valid.extend(0..n as u32),
        Some(_) => (0..n as u32).for_each(|i| {
            if first.is_valid(i as usize) {
                valid.push(i);
            } else {
                nulls.push(i);
            }
        }),
    }
    scratch.clear();
    let normal = normalized(first, n, k0.descending, scratch, &valid);
    if normal == Normal::None {
        order.extend(0..n as u32);
        order.sort_by(|&a, &b| compare_rows(keys, a as usize, b as usize));
        return;
    }
    scratch.sort_unstable();
    // What tells rows apart that have the same `u64`.
    let ties = &keys[usize::from(normal == Normal::Whole)..];
    if k0.nulls_first {
        push_run(order, &nulls, &keys[1..]);
    }
    let mut i = 0;
    while i < scratch.len() {
        let mut j = i + 1;
        while j < scratch.len() && scratch[j].0 == scratch[i].0 {
            j += 1;
        }
        let start = order.len();
        order.extend(scratch[i..j].iter().map(|p| p.1));
        if j - i > 1 && !ties.is_empty() {
            order[start..].sort_by(|&a, &b| compare_rows(ties, a as usize, b as usize));
        }
        i = j;
    }
    if !k0.nulls_first {
        push_run(order, &nulls, &keys[1..]);
    }
}

/// Appends rows equal on the first key, sorted stably on the rest.
fn push_run(order: &mut Vec<u32>, run: &[u32], rest: &[Key<'_>]) {
    let start = order.len();
    order.extend_from_slice(run);
    if !rest.is_empty() {
        order[start..].sort_by(|&a, &b| compare_rows(rest, a as usize, b as usize));
    }
}

#[cfg(test)]
#[path = "order_tests.rs"]
mod tests;
