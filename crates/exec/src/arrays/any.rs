//! `x op ANY (a)` and `x op ALL (a)`.

use std::borrow::Cow;

use super::call::{Arg, Cx, Sink};
use crate::batch::{Column, Sel, Values};
use crate::error::Result;
use crate::eval::Val;
use crate::eval::room::Room;
use crate::expr::BinaryOp;
use crate::func::Func;
use crate::scalar::eval::Env;
use crate::scalar::like::like;
use crate::scalar::ops;
use crate::types::array::ArrayRef;
use crate::types::packed::{le, unpack, with_cmp};
use crate::types::{Datum, SqlType, TypeKind};

/// The operator of `ANY` and `ALL`, its result a `boolean`.
#[derive(Clone, Debug, PartialEq)]
pub enum Test {
    /// A comparison or a pattern match.
    Op(BinaryOp),
    /// A function of the value and the element.
    Func(Func),
}

impl Test {
    /// Whether it compares, which never fails.
    pub(crate) fn is_comparison(&self) -> bool {
        matches!(self, Test::Op(op) if op.is_comparison())
    }
}

/// `ScalarArrayOpExpr`: whether any element passes, or all do. A null
/// element, or a null value beside some element, may have passed or not.
pub(super) fn test(
    cx: &Cx<'_>,
    test: &Test,
    all: bool,
    args: &[Arg<'_>],
    out: &mut Sink<'_, '_>,
) -> Result<bool> {
    let Some(array) = args[1] else {
        return Ok(false);
    };
    let a = ArrayRef::of(array);
    if a.len() == 0 {
        return out.bool(all);
    }
    let strict = match test {
        Test::Op(_) => true,
        Test::Func(f) => f.is_strict(),
    };
    let value = args[0];
    let (Some(x), true) = (value, strict) else {
        return match strict {
            true => Ok(false),
            false => by_function(cx, test, all, value, &a, out),
        };
    };
    let op = match test {
        Test::Func(_) => return by_function(cx, test, all, value, &a, out),
        Test::Op(op) => *op,
    };
    let mut unknown = false;
    // Stops at the first element that decides.
    macro_rules! scan {
        (|$y:ident| $passes:expr) => {{
            for i in 0..a.len() {
                if a.is_null(i) {
                    unknown = true;
                    continue;
                }
                let $y = a.raw(i);
                let passes = $passes;
                if passes != all {
                    return out.bool(!all);
                }
            }
        }};
    }
    if op.is_pattern() {
        let ci = matches!(op, BinaryOp::ILike | BinaryOp::NotILike);
        let not = matches!(op, BinaryOp::NotLike | BinaryOp::NotILike);
        scan!(|y| like(x, y, ci)? != not);
    } else {
        // Both sides are of one kind but for `text` and `varchar`.
        with_cmp!(a.element(), |cmp| scan!(|y| ops::compare(op, cmp(x, y))));
    }
    match unknown {
        true => Ok(false),
        false => out.bool(all),
    }
}

fn by_function(
    cx: &Cx<'_>,
    test: &Test,
    all: bool,
    value: Arg<'_>,
    a: &ArrayRef<'_>,
    out: &mut Sink<'_, '_>,
) -> Result<bool> {
    let Test::Func(f) = test else {
        return Ok(false);
    };
    let x = value.map_or(Datum::Null, |b| unpack(cx.kinds[0], b));
    let mut operands = [x, Datum::Null];
    let mut unknown = false;
    for y in a.datums() {
        operands[1] = y;
        match f.call(&operands, cx.env)? {
            Datum::Bool(b) if b != all => return out.bool(!all),
            Datum::Null => unknown = true,
            _ => {}
        }
    }
    match unknown {
        true => Ok(false),
        false => out.bool(all),
    }
}

/// The most elements that are compared one after another with a whole column.
const FEW: usize = 16;

/// `x = ANY (a)`, or `x <> ALL (a)`, for one array and a column of whole
/// numbers: a loop for each element, or a lookup in a table of them.
pub(super) fn fast(
    test: &Test,
    all: bool,
    args: &[Val<'_>],
    n: usize,
    sel: Sel<'_>,
    env: &Env<'_>,
) -> Option<Result<Val<'static>>> {
    let ([Val::Col(c), Val::Const(Datum::Array(b), _)], Test::Op(op)) = (args, test) else {
        return None;
    };
    let member = match (op, all) {
        (BinaryOp::Eq, false) => true,
        (BinaryOp::Ne, true) => false,
        _ => return None,
    };
    let a = ArrayRef::of(b);
    if a.len() == 0 {
        return None;
    }
    let beside = a.len() * (size_of::<i64>() + 4 * size_of::<Option<&[u8]>>());
    let _held = match Room::new(env.budget).beside(beside) {
        Ok(held) => held,
        Err(e) => return Some(Err(e)),
    };
    let unknown = a.has_nulls();
    let items = (0..a.len()).filter_map(|i| a.item(i));
    let hits = match (&c.values, a.element()) {
        (Values::I16(v), _) => among(v, &numbers(&a, i16::from_le_bytes), n),
        (Values::I32(v), _) => among(v, &numbers(&a, i32::from_le_bytes), n),
        (Values::I64(v), k) if k.is_oid() => {
            among(v, &numbers(&a, |b| u32::from_le_bytes(b).into()), n)
        }
        (Values::I64(v), TypeKind::Char) => among(v, &numbers(&a, |[b]: [u8; 1]| b.into()), n),
        (Values::I64(v), _) => among(v, &numbers(&a, i64::from_le_bytes), n),
        (Values::Bytes { .. }, TypeKind::Text | TypeKind::Bytea) => {
            let table = Table::new(items.clone(), |b| hash(b), a.len());
            let mut hits = vec![0u8; n];
            sel.for_each(|i| {
                let x = c.values.bytes(i);
                hits[i] = u8::from(table.has(hash(x), |y| *y == x));
            });
            hits
        }
        _ => return None,
    };
    // Beside a null, no match is unknown.
    let mut validity = c.validity.clone();
    if unknown {
        let v = validity.get_or_insert_with(|| crate::bitmap::Bitmap::all_set(n));
        let misses = hits.iter().enumerate().filter(|(_, h)| **h == 0);
        misses.for_each(|(i, _)| v.set(i, false));
    }
    let values = match member {
        true => hits,
        false => hits.into_iter().map(|h| 1 - h).collect(),
    };
    Some(Ok(Val::Col(Cow::Owned(Column {
        ty: SqlType::BOOL,
        values: Values::Bool(values),
        validity,
        charge: None,
    }))))
}

/// The elements that are not null, `W` bytes each.
fn numbers<const W: usize, T>(a: &ArrayRef<'_>, read: impl Fn([u8; W]) -> T) -> Vec<T> {
    let all = a.fixed::<W>().iter();
    match a.has_nulls() {
        false => all.map(|b| read(*b)).collect(),
        true => all
            .enumerate()
            .filter(|(i, _)| !a.is_null(*i))
            .map(|(_, b)| read(*b))
            .collect(),
    }
}

/// 1 for each of the first `n` of `v` that is among `items`.
fn among<T: Copy + Default + PartialEq + Into<i64>>(v: &[T], items: &[T], n: usize) -> Vec<u8> {
    let mut hits = vec![0u8; n];
    let kept = (items.len() > n).then(|| near(&v[..n], items));
    let items = kept.as_deref().unwrap_or(items);
    if items.len() <= FEW {
        for x in items.iter().copied() {
            for (h, y) in hits.iter_mut().zip(&v[..n]) {
                *h |= u8::from(*y == x);
            }
        }
        return hits;
    }
    // An open addressed set, at most half full, of the numbers themselves:
    // it is as small as it can be, since a long list is one for each batch.
    // Zero is an empty slot, and looked for apart.
    let zero = T::default();
    let has_zero = items.contains(&zero);
    let bits = (2 * items.len()).next_power_of_two().trailing_zeros();
    let mut slots = vec![zero; 1 << bits];
    let mask = slots.len() - 1;
    let start = |x: T| (mix(x) >> (64 - bits)) as usize;
    // Where `x` is, or would be.
    let find = |slots: &[T], x: T| {
        let mut at = start(x);
        while slots[at & mask] != zero && slots[at & mask] != x {
            at += 1;
        }
        at & mask
    };
    for x in items {
        let at = find(&slots, *x);
        slots[at] = *x;
    }
    for (h, y) in hits.iter_mut().zip(&v[..n]) {
        let y = *y;
        *h = u8::from(if y == zero {
            has_zero
        } else {
            slots[find(&slots, y)] == y
        });
    }
    hits
}

/// A hash of a number of which the top bits are spread.
#[inline]
fn mix<T: Into<i64>>(x: T) -> u64 {
    (x.into() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
}

/// Those of a list longer than a batch that may be in it: all that are, and
/// a few in a hundred of the others. The table of a whole list would be
/// built, and miss the nearest cache, for every batch.
fn near<T: Copy + Default + Into<i64>>(v: &[T], items: &[T]) -> Vec<T> {
    let mut seen = [0u64; 1024];
    let bit = |x: T| (mix(x) >> 48) as usize;
    for y in v {
        let b = bit(*y);
        seen[b / 64] |= 1 << (b % 64);
    }
    let mut kept = vec![T::default(); items.len()];
    let mut len = 0;
    for x in items {
        let b = bit(*x);
        kept[len] = *x;
        len += (seen[b / 64] >> (b % 64) & 1) as usize;
    }
    kept.truncate(len);
    kept
}

/// A hash of which the top bits are spread.
pub(crate) fn hash(b: &[u8]) -> u64 {
    let mut chunks = b.chunks_exact(8);
    let mut h = b.len() as u64;
    let mut add = |w: u64| h = (h.rotate_left(5) ^ w).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    chunks.by_ref().for_each(|c| add(u64::from_le_bytes(le(c))));
    let mut last = [0; 8];
    last[..chunks.remainder().len()].copy_from_slice(chunks.remainder());
    add(u64::from_le_bytes(last));
    h
}

/// A set, open addressed, at most half full.
struct Table<T> {
    slots: Vec<Option<T>>,
    shift: u32,
}

impl<T: PartialEq> Table<T> {
    fn new(items: impl Iterator<Item = T>, hash: impl Fn(&T) -> u64, len: usize) -> Table<T> {
        let bits = (2 * len.max(1)).next_power_of_two().trailing_zeros();
        let mut slots: Vec<Option<T>> = Vec::new();
        slots.resize_with(1 << bits, || None);
        let shift = 64 - bits;
        for x in items {
            let mut at = (hash(&x) >> shift) as usize;
            while slots[at].as_ref().is_some_and(|y| *y != x) {
                at = (at + 1) & (slots.len() - 1);
            }
            slots[at] = Some(x);
        }
        Table { slots, shift }
    }

    #[inline]
    fn has(&self, hash: u64, same: impl Fn(&T) -> bool) -> bool {
        let mut at = (hash >> self.shift) as usize;
        while let Some(x) = &self.slots[at] {
            if same(x) {
                return true;
            }
            at = (at + 1) & (self.slots.len() - 1);
        }
        false
    }
}
