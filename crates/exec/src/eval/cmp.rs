//! Comparison kernels: `= <> < <= > >=` on two operands of one kind, with
//! Postgres's float order (NaN equal to itself and above everything) and
//! bytewise strings (the `C` collation).

use std::borrow::Cow;

use super::{Val, and_validity};
use crate::batch::{Column, Sel, Values};
use crate::error::Result;
use crate::expr::BinaryOp;
use crate::scalar::bits::Bits;
use crate::scalar::search;
use crate::scalar::vector::Vector;
use crate::scalar::{numeric, ops};
use crate::types::record;
use crate::types::{Datum, SqlType, TypeKind, array, bpchar_trim, jsonb, packed};

/// `l op r` as a boolean operand.
pub(super) fn compare(
    op: BinaryOp,
    l: Val<'_>,
    r: Val<'_>,
    n: usize,
    sel: Sel<'_>,
) -> Result<Val<'static>> {
    match (l, r) {
        (Val::Const(a, _), Val::Const(b, _)) => Ok(Val::Const(
            if a.is_null() || b.is_null() {
                Datum::Null
            } else {
                Datum::Bool(ops::compare(op, ops::cmp(&a, &b)))
            },
            SqlType::BOOL,
        )),
        (Val::Col(c), Val::Const(d, _)) => col_const(op, &c, &d, n, sel),
        (Val::Const(d, _), Val::Col(c)) => col_const(flip(op), &c, &d, n, sel),
        (Val::Col(a), Val::Col(b)) => col_col(op, &a, &b, n, sel),
    }
}

/// The operator with its operands swapped: `c < x` is `x > c`.
fn flip(op: BinaryOp) -> BinaryOp {
    match op {
        BinaryOp::Lt => BinaryOp::Gt,
        BinaryOp::Le => BinaryOp::Ge,
        BinaryOp::Gt => BinaryOp::Lt,
        BinaryOp::Ge => BinaryOp::Le,
        o => o,
    }
}

fn bool_col(values: Vec<u8>, validity: Option<crate::batch::Bitmap>) -> Val<'static> {
    Val::Col(Cow::Owned(Column {
        ty: SqlType::BOOL,
        values: Values::Bool(values),
        validity,
        charge: None,
    }))
}

/// Runs `f` on every physical row of `v`: dense over a slice, with no
/// bounds check in the loop, so it vectorizes.
#[inline]
fn dense<T: Copy>(v: &[T], n: usize, f: impl Fn(T) -> bool) -> Vec<u8> {
    v[..n].iter().map(|&a| u8::from(f(a))).collect()
}

/// `dense` over two columns.
#[inline]
fn dense2<T: Copy>(x: &[T], y: &[T], n: usize, f: impl Fn(T, T) -> bool) -> Vec<u8> {
    x[..n]
        .iter()
        .zip(&y[..n])
        .map(|(&a, &b)| u8::from(f(a, b)))
        .collect()
}

/// Runs `f(i)` for the selected rows only, leaving others 0.
fn sparse(n: usize, sel: Sel<'_>, f: impl Fn(usize) -> bool) -> Vec<u8> {
    let mut out = vec![0u8; n];
    sel.for_each(|i| out[i] = u8::from(f(i)));
    out
}

macro_rules! ord_kernel {
    ($op:expr, $a:expr, $b:expr) => {
        match $op {
            BinaryOp::Eq => $a == $b,
            BinaryOp::Ne => $a != $b,
            BinaryOp::Lt => $a < $b,
            BinaryOp::Le => $a <= $b,
            BinaryOp::Gt => $a > $b,
            _ => $a >= $b,
        }
    };
}

/// `f32` or `f64`.
trait Float: Copy + PartialOrd {
    fn is_nan(self) -> bool;
}

impl Float for f32 {
    #[inline(always)]
    fn is_nan(self) -> bool {
        f32::is_nan(self)
    }
}

impl Float for f64 {
    #[inline(always)]
    fn is_nan(self) -> bool {
        f64::is_nan(self)
    }
}

/// Postgres's float comparison, branch-free: NaN = NaN, NaN above all.
/// Always inlined, so the match on a constant operator folds away in
/// each kernel's loop.
#[inline(always)]
fn float_op<T: Float>(op: BinaryOp, a: T, b: T) -> bool {
    let (an, bn) = (a.is_nan(), b.is_nan());
    let eq = (a == b) | (an & bn);
    let lt = !an & (bn | (a < b));
    match op {
        BinaryOp::Eq => eq,
        BinaryOp::Ne => !eq,
        BinaryOp::Lt => lt,
        BinaryOp::Le => lt | eq,
        BinaryOp::Gt => !(lt | eq),
        _ => !lt,
    }
}

/// A float column against a constant: with the constant not NaN, each
/// operator is one IEEE compare (a NaN row fails every ordered compare,
/// which is where Postgres puts it, above everything), so the loop
/// vectorizes; a NaN constant is equal only to NaN rows.
fn float_const<T: Float>(op: BinaryOp, v: &[T], x: T, n: usize) -> Vec<u8> {
    if x.is_nan() {
        return match op {
            BinaryOp::Eq | BinaryOp::Ge => dense(v, n, |a: T| a.is_nan()),
            BinaryOp::Ne | BinaryOp::Lt => dense(v, n, |a: T| !a.is_nan()),
            BinaryOp::Le => vec![1; n],
            _ => vec![0; n],
        };
    }
    match op {
        BinaryOp::Eq => dense(v, n, |a| a == x),
        BinaryOp::Ne => dense(v, n, |a| a != x),
        BinaryOp::Lt => dense(v, n, |a| a < x),
        BinaryOp::Le => dense(v, n, |a| a <= x),
        BinaryOp::Gt => dense(v, n, |a| (a > x) | a.is_nan()),
        _ => dense(v, n, |a| (a >= x) | a.is_nan()),
    }
}

/// Byte strings: equality settles on the lengths before the bytes.
#[inline(always)]
fn bytes_op(op: BinaryOp, a: &[u8], b: &[u8]) -> bool {
    match op {
        BinaryOp::Eq => a == b,
        BinaryOp::Ne => a != b,
        _ => ops::compare(op, a.cmp(b)),
    }
}

/// Two `bit`s, or two `bit varying`s.
fn bits_op(op: BinaryOp, a: &[u8], b: &[u8]) -> bool {
    match op {
        BinaryOp::Eq => a == b,
        BinaryOp::Ne => a != b,
        _ => ops::compare(op, Bits::of(a).cmp(&Bits::of(b))),
    }
}

/// Two arrays of one type. A null row holds no bytes, and no array is so.
fn array_op(op: BinaryOp, a: &[u8], b: &[u8]) -> bool {
    match op {
        _ if a.is_empty() || b.is_empty() => false,
        BinaryOp::Eq => array::equal(a, b),
        BinaryOp::Ne => !array::equal(a, b),
        _ => ops::compare(op, array::compare(a, b)),
    }
}

/// Two documents, of which none is empty bytes either.
fn jsonb_op(op: BinaryOp, a: &[u8], b: &[u8]) -> bool {
    match op {
        _ if a.is_empty() || b.is_empty() => false,
        BinaryOp::Eq => jsonb::equal(a, b),
        BinaryOp::Ne => !jsonb::equal(a, b),
        _ => ops::compare(op, jsonb::compare(a, b)),
    }
}

/// An operator on two values of `int2vector` or `oidvector`.
fn numbers_op(o: BinaryOp, a: &[u8], b: &[u8]) -> bool {
    match o {
        BinaryOp::Eq | BinaryOp::IsNotDistinctFrom => a == b,
        BinaryOp::Ne | BinaryOp::IsDistinctFrom => a != b,
        _ => ops::compare(o, packed::compare::numbers(a, b)),
    }
}

/// Two vectors, of which none has no elements either.
fn vector_op(op: BinaryOp, a: &[u8], b: &[u8]) -> bool {
    let (a, b) = (Vector::of(a), Vector::of(b));
    match op {
        BinaryOp::Eq => a == b,
        BinaryOp::Ne => a != b,
        _ => ops::compare(op, a.cmp(&b)),
    }
}

/// Two `tsvector`s or two `tsquery`s.
fn search_op(op: BinaryOp, kind: TypeKind, a: &[u8], b: &[u8]) -> bool {
    match op {
        BinaryOp::Eq => search::equal(kind, a, b),
        BinaryOp::Ne => !search::equal(kind, a, b),
        _ => ops::compare(op, search::compare(kind, a, b)),
    }
}

/// Monomorphised over the operator so each loop is a plain compare.
macro_rules! per_op {
    ($op:expr, |$o:ident| $body:expr) => {
        match $op {
            BinaryOp::Eq => {
                let $o = BinaryOp::Eq;
                $body
            }
            BinaryOp::Ne => {
                let $o = BinaryOp::Ne;
                $body
            }
            BinaryOp::Lt => {
                let $o = BinaryOp::Lt;
                $body
            }
            BinaryOp::Le => {
                let $o = BinaryOp::Le;
                $body
            }
            BinaryOp::Gt => {
                let $o = BinaryOp::Gt;
                $body
            }
            _ => {
                let $o = BinaryOp::Ge;
                $body
            }
        }
    };
}

fn col_const(op: BinaryOp, c: &Column, d: &Datum, n: usize, sel: Sel<'_>) -> Result<Val<'static>> {
    if d.is_null() {
        return Ok(Val::Const(Datum::Null, SqlType::BOOL));
    }
    let v = per_op!(op, |o| match (&c.values, d) {
        (
            Values::I64(v),
            Datum::Int8(x)
            | Datum::Time(x)
            | Datum::Timestamp(x)
            | Datum::TimestampTz(x)
            | Datum::Word(_, x),
        ) => {
            let x = *x;
            dense(v, n, |a| ord_kernel!(o, a, x))
        }
        (Values::I32(v), Datum::Int4(x) | Datum::Date(x)) => {
            let x = *x;
            dense(v, n, |a| ord_kernel!(o, a, x))
        }
        (Values::I16(v), Datum::Int2(x)) => {
            let x = *x;
            dense(v, n, |a| ord_kernel!(o, a, x))
        }
        (Values::Bool(v), Datum::Bool(x)) => {
            let x = u8::from(*x);
            dense(v, n, |a| ord_kernel!(o, a, x))
        }
        (Values::I64(v), Datum::Oid(x)) => {
            let x = i64::from(*x);
            dense(v, n, |a| ord_kernel!(o, a, x))
        }
        (Values::U128(v), Datum::Uuid(x)) => {
            let x = u128::from_be_bytes(*x);
            dense(v, n, |a| ord_kernel!(o, a, x))
        }
        (Values::U128(v), Datum::TimeTz(x)) => {
            let x = x.key();
            dense(v, n, |a| ord_kernel!(o, a, x))
        }
        (Values::Interval(v), Datum::Interval(x)) => {
            let x = x.span();
            dense(v, n, |a| ord_kernel!(o, a.span(), x))
        }
        (Values::F32(v), Datum::Float4(x)) => float_const(o, v, *x, n),
        (Values::F64(v), Datum::Float8(x)) => float_const(o, v, *x, n),
        (Values::Numeric(v), Datum::Numeric(x)) => {
            sparse(n, sel, |i| ops::compare(o, numeric::cmp(v[i], *x)))
        }
        (Values::Bytes { .. }, Datum::Text(x)) => {
            let x = x.as_bytes();
            sparse(n, sel, |i| bytes_op(o, c.values.bytes(i), x))
        }
        (Values::Bytes { .. }, Datum::Packed(TypeKind::Bit | TypeKind::Varbit, x)) => {
            sparse(n, sel, |i| bits_op(o, c.values.bytes(i), x))
        }
        (Values::Bytes { .. }, Datum::Packed(TypeKind::Vector, x)) => {
            sparse(n, sel, |i| vector_op(o, c.values.bytes(i), x))
        }
        (Values::Bytes { .. }, Datum::Packed(k, x)) if search::is(*k) => {
            sparse(n, sel, |i| search_op(o, *k, c.values.bytes(i), x))
        }
        (Values::Bytes { .. }, Datum::Packed(TypeKind::OidVector, x)) => {
            sparse(n, sel, |i| numbers_op(o, c.values.bytes(i), x))
        }
        (Values::Bytes { .. }, Datum::Array(x) | Datum::Packed(TypeKind::Int2Vector, x)) => {
            sparse(n, sel, |i| array_op(o, c.values.bytes(i), x))
        }
        (Values::Bytes { .. }, Datum::Packed(TypeKind::Record, x)) => sparse(n, sel, |i| {
            ops::compare(o, record::compare(c.values.bytes(i), x))
        }),
        (Values::Bytes { .. }, Datum::Bytea(x))
        | (Values::Bytes { .. }, Datum::Packed(TypeKind::Inet | TypeKind::Cidr, x)) => {
            sparse(n, sel, |i| bytes_op(o, c.values.bytes(i), x))
        }
        (Values::Bytes { .. }, Datum::Jsonb(x)) => {
            sparse(n, sel, |i| jsonb_op(o, c.values.bytes(i), x))
        }
        (Values::Bytes { .. }, Datum::Bpchar(x)) => {
            let x = bpchar_trim(x.as_bytes());
            sparse(n, sel, |i| bytes_op(o, bpchar_trim(c.values.bytes(i)), x))
        }
        _ => unreachable!("comparison of {:?} with {d:?}", c.ty),
    });
    Ok(bool_col(v, c.validity.clone()))
}

fn col_col(op: BinaryOp, a: &Column, b: &Column, n: usize, sel: Sel<'_>) -> Result<Val<'static>> {
    let v = per_op!(op, |o| match (&a.values, &b.values) {
        (Values::I64(x), Values::I64(y)) => dense2(x, y, n, |a, b| ord_kernel!(o, a, b)),
        (Values::I32(x), Values::I32(y)) => dense2(x, y, n, |a, b| ord_kernel!(o, a, b)),
        (Values::I16(x), Values::I16(y)) => dense2(x, y, n, |a, b| ord_kernel!(o, a, b)),
        (Values::Bool(x), Values::Bool(y)) => dense2(x, y, n, |a, b| ord_kernel!(o, a, b)),
        (Values::U128(x), Values::U128(y)) => dense2(x, y, n, |a, b| ord_kernel!(o, a, b)),
        (Values::Interval(x), Values::Interval(y)) => {
            dense2(x, y, n, |a, b| ord_kernel!(o, a.span(), b.span()))
        }
        (Values::F32(x), Values::F32(y)) => dense2(x, y, n, |a, b| float_op(o, a, b)),
        (Values::F64(x), Values::F64(y)) => dense2(x, y, n, |a, b| float_op(o, a, b)),
        (Values::Numeric(x), Values::Numeric(y)) => {
            sparse(n, sel, |i| ops::compare(o, numeric::cmp(x[i], y[i])))
        }
        (Values::Bytes { .. }, Values::Bytes { .. })
            if a.ty.kind.is_array() || a.ty.kind == TypeKind::Int2Vector =>
        {
            sparse(n, sel, |i| {
                array_op(o, a.values.bytes(i), b.values.bytes(i))
            })
        }
        (Values::Bytes { .. }, Values::Bytes { .. }) if a.ty.kind == TypeKind::Record => {
            sparse(n, sel, |i| ops::compare(o, a.compare_bytes(i, b, i)))
        }
        (Values::Bytes { .. }, Values::Bytes { .. })
            if matches!(a.ty.kind, TypeKind::Bit | TypeKind::Varbit) =>
        {
            sparse(n, sel, |i| bits_op(o, a.values.bytes(i), b.values.bytes(i)))
        }
        (Values::Bytes { .. }, Values::Bytes { .. }) if a.ty.kind == TypeKind::Vector => {
            sparse(n, sel, |i| {
                vector_op(o, a.values.bytes(i), b.values.bytes(i))
            })
        }
        (Values::Bytes { .. }, Values::Bytes { .. }) if search::is(a.ty.kind) => {
            sparse(n, sel, |i| {
                search_op(o, a.ty.kind, a.values.bytes(i), b.values.bytes(i))
            })
        }
        (Values::Bytes { .. }, Values::Bytes { .. }) if a.ty.kind == TypeKind::OidVector => {
            sparse(n, sel, |i| {
                numbers_op(o, a.values.bytes(i), b.values.bytes(i))
            })
        }
        (Values::Bytes { .. }, Values::Bytes { .. }) if a.ty.kind == TypeKind::Jsonb => {
            sparse(n, sel, |i| {
                jsonb_op(o, a.values.bytes(i), b.values.bytes(i))
            })
        }
        (Values::Bytes { .. }, Values::Bytes { .. }) => sparse(n, sel, |i| {
            let (x, y) = (a.values.bytes(i), b.values.bytes(i));
            if matches!(o, BinaryOp::Eq | BinaryOp::Ne) && x.len() == y.len() {
                // Padding of one length cannot make unlike bytes equal.
                (x == y) == (o == BinaryOp::Eq)
            } else {
                bytes_op(o, a.key_bytes(i), b.key_bytes(i))
            }
        }),
        _ => unreachable!("comparison of {:?} with {:?}", a.ty, b.ty),
    });
    Ok(bool_col(
        v,
        and_validity(a.validity.as_ref(), b.validity.as_ref()),
    ))
}
