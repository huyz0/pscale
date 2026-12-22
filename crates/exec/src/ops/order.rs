//! Postgres's sort order over columns, and a stable sort of row numbers
//! under it.
//!
//! The first key, when it is fixed-width, is turned into a `u64` whose
//! unsigned order is Postgres's order for that type; the rows are sorted
//! on `(key, row number)`, which is stable because row numbers are
//! distinct, and runs of equal first keys are then sorted on the rest of
//! the keys with the comparator. Other first keys use the comparator
//! throughout.

use std::cmp::Ordering;

use crate::batch::{Column, Values};
use crate::plan::SortKey;
use crate::scalar::numeric;
use crate::types::float8_cmp;

/// One sort key: its column and direction.
pub(super) type Key<'a> = (&'a Column, &'a SortKey);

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
        _ => x.key_bytes(a).cmp(y.key_bytes(b)),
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

/// A `u64` whose unsigned order is the value order, or `None` for a type
/// without one.
fn normalized(
    c: &Column,
    n: usize,
    descending: bool,
    out: &mut Vec<(u64, u32)>,
    rows: &[u32],
) -> bool {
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
        _ => return false,
    }
    true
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
    if !normalized(first, n, k0.descending, scratch, &valid) {
        order.extend(0..n as u32);
        order.sort_by(|&a, &b| compare_rows(keys, a as usize, b as usize));
        return;
    }
    scratch.sort_unstable();
    let rest = &keys[1..];
    if k0.nulls_first {
        push_run(order, &nulls, rest);
    }
    let mut i = 0;
    while i < scratch.len() {
        let mut j = i + 1;
        while j < scratch.len() && scratch[j].0 == scratch[i].0 {
            j += 1;
        }
        let start = order.len();
        order.extend(scratch[i..j].iter().map(|p| p.1));
        if j - i > 1 && !rest.is_empty() {
            order[start..].sort_by(|&a, &b| compare_rows(rest, a as usize, b as usize));
        }
        i = j;
    }
    if !k0.nulls_first {
        push_run(order, &nulls, rest);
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
