//! Arithmetic kernels: `+ - * / %` on integers and floats run dense with
//! wrapping operations and flags, then check the flags on the selected,
//! valid rows only; `numeric` goes row by row.

use std::borrow::Cow;

use super::{Val, and_validity, broadcast};
use crate::batch::{Bitmap, Column, Sel, Values};
use crate::error::Result;
use crate::expr::BinaryOp;
use crate::scalar::{numeric, ops};
use crate::types::{Datum, SqlType, TypeKind};

/// `l op r`.
pub(super) fn arith(
    op: BinaryOp,
    l: Val<'_>,
    r: Val<'_>,
    n: usize,
    sel: Sel<'_>,
) -> Result<Val<'static>> {
    match (l, r) {
        (Val::Const(a, ty), Val::Const(b, _)) => Ok(Val::Const(
            if a.is_null() || b.is_null() {
                Datum::Null
            } else {
                ops::binary(op, &a, &b)?
            },
            ty,
        )),
        (Val::Const(a, ty), _) | (_, Val::Const(a, ty)) if a.is_null() => {
            Ok(Val::Const(Datum::Null, ty))
        }
        (l, r) => {
            // Constants are broadcast: one pass of the kernel either way,
            // and the column-column loop is the one tuned.
            let a = as_col(l, n)?;
            let b = as_col(r, n)?;
            let validity = and_validity(a.validity.as_ref(), b.validity.as_ref());
            let values = kernel(op, a.ty, &a.values, &b.values, n, sel, validity.as_ref())?;
            Ok(Val::Col(Cow::Owned(Column {
                ty: SqlType::of(a.ty.kind),
                values,
                validity,
            })))
        }
    }
}

fn as_col(v: Val<'_>, n: usize) -> Result<Cow<'_, Column>> {
    Ok(match v {
        Val::Col(c) => c,
        Val::Const(d, ty) => Cow::Owned(broadcast(&d, ty, n)?),
    })
}

/// Calls `f` on each selected row that is valid.
#[inline]
fn checked_rows(
    sel: Sel<'_>,
    valid: Option<&Bitmap>,
    mut f: impl FnMut(usize) -> Result<()>,
) -> Result<()> {
    let mut r = Ok(());
    let _ = sel.any(|i| {
        if valid.is_none_or(|v| v.get(i))
            && let Err(e) = f(i)
        {
            r = Err(e);
            return true;
        }
        false
    });
    r
}

/// One dense pass of `f` over two slices into a new vector, OR-ing the
/// error flag `f` returns: no branch and no bounds check in the loop.
#[inline]
fn dense<T: Copy, R: Copy + Default>(
    x: &[T],
    y: &[T],
    f: impl Fn(T, T) -> (R, bool),
) -> (Vec<R>, bool) {
    let mut out = vec![R::default(); x.len()];
    let mut bad = false;
    for ((o, &a), &b) in out.iter_mut().zip(x).zip(y) {
        let (v, e) = f(a, b);
        *o = v;
        bad |= e;
    }
    (out, bad)
}

macro_rules! int_kernel {
    ($t:ty, $kind:expr, $op:expr, $x:expr, $y:expr, $n:expr, $sel:expr, $valid:expr) => {{
        let (x, y): (&[$t], &[$t]) = (&$x[..$n], &$y[..$n]);
        let (out, bad) = match $op {
            BinaryOp::Add => dense(x, y, |a: $t, b| a.overflowing_add(b)),
            BinaryOp::Sub => dense(x, y, |a: $t, b| a.overflowing_sub(b)),
            BinaryOp::Mul => dense(x, y, |a: $t, b| a.overflowing_mul(b)),
            // A zero divisor is replaced by 1 so the pass cannot trap, and
            // MIN % -1 is 0 as in Postgres.
            BinaryOp::Div => dense(x, y, |a: $t, b| {
                let (v, o) = a.overflowing_div(if b == 0 { 1 } else { b });
                (v, o | (b == 0))
            }),
            _ => dense(x, y, |a: $t, b| {
                let v = if b == -1 {
                    0
                } else {
                    a.wrapping_rem(if b == 0 { 1 } else { b })
                };
                (v, b == 0)
            }),
        };
        if bad {
            // Rare: find the first selected valid row that fails, with the
            // scalar operation and its own error.
            checked_rows($sel, $valid, |i| {
                ops::int_arith($op, $kind, i64::from(x[i]), i64::from(y[i])).map(|_| ())
            })?;
        }
        out
    }};
}

/// Whether `a op b` is an error in Postgres's float8 operators, written so
/// the pass over a column vectorizes; `ops::float_arith` is the reference.
#[inline]
fn float_bad(op: BinaryOp, a: f64, b: f64, r: f64) -> bool {
    let over = r.is_infinite() & a.is_finite();
    match op {
        BinaryOp::Add | BinaryOp::Sub => over & b.is_finite(),
        BinaryOp::Mul => (over & b.is_finite()) | ((r == 0.0) & (a != 0.0) & (b != 0.0)),
        _ => ((b == 0.0) & !a.is_nan()) | over | ((r == 0.0) & (a != 0.0) & b.is_finite()),
    }
}

fn kernel(
    op: BinaryOp,
    ty: SqlType,
    a: &Values,
    b: &Values,
    n: usize,
    sel: Sel<'_>,
    valid: Option<&Bitmap>,
) -> Result<Values> {
    Ok(match (a, b) {
        (Values::I16(x), Values::I16(y)) => {
            Values::I16(int_kernel!(i16, TypeKind::Int2, op, x, y, n, sel, valid))
        }
        (Values::I32(x), Values::I32(y)) => {
            Values::I32(int_kernel!(i32, TypeKind::Int4, op, x, y, n, sel, valid))
        }
        (Values::I64(x), Values::I64(y)) => {
            Values::I64(int_kernel!(i64, TypeKind::Int8, op, x, y, n, sel, valid))
        }
        (Values::F64(x), Values::F64(y)) => {
            let (x, y) = (&x[..n], &y[..n]);
            let (out, bad) = match op {
                BinaryOp::Add => dense(x, y, |a, b| (a + b, float_bad(BinaryOp::Add, a, b, a + b))),
                BinaryOp::Sub => dense(x, y, |a, b| (a - b, float_bad(BinaryOp::Sub, a, b, a - b))),
                BinaryOp::Mul => dense(x, y, |a, b| (a * b, float_bad(BinaryOp::Mul, a, b, a * b))),
                _ => dense(x, y, |a, b| (a / b, float_bad(BinaryOp::Div, a, b, a / b))),
            };
            if bad {
                checked_rows(sel, valid, |i| ops::float_arith(op, x[i], y[i]).map(|_| ()))?;
            }
            Values::F64(out)
        }
        (Values::Numeric(x), Values::Numeric(y)) => {
            let f = match op {
                BinaryOp::Add => numeric::add,
                BinaryOp::Sub => numeric::sub,
                BinaryOp::Mul => numeric::mul,
                BinaryOp::Div => numeric::div,
                _ => numeric::rem,
            };
            let mut out = vec![crate::types::Numeric::from_i64(0); n];
            checked_rows(sel, valid, |i| {
                out[i] = f(x[i], y[i])?;
                Ok(())
            })?;
            Values::Numeric(out)
        }
        _ => unreachable!("arithmetic on {ty}"),
    })
}

/// Unary minus on an integer or float column, dense; an integer's minimum
/// has no negation (`22003`) on a selected valid row. `None` for other
/// kinds, which go row by row.
pub(super) fn neg(c: &Column, n: usize, sel: Sel<'_>) -> Result<Option<Val<'static>>> {
    macro_rules! int_neg {
        ($v:expr, $kind:expr, $variant:ident) => {{
            let v = &$v[..n];
            let mut bad = false;
            let out: Vec<_> = v
                .iter()
                .map(|&a| {
                    let (r, o) = a.overflowing_neg();
                    bad |= o;
                    r
                })
                .collect();
            if bad {
                checked_rows(sel, c.validity.as_ref(), |i| {
                    v[i].checked_neg()
                        .map(|_| ())
                        .ok_or_else(|| ops::int_out_of_range($kind))
                })?;
            }
            Values::$variant(out)
        }};
    }
    let values = match &c.values {
        Values::I16(v) => int_neg!(v, TypeKind::Int2, I16),
        Values::I32(v) => int_neg!(v, TypeKind::Int4, I32),
        Values::I64(v) => int_neg!(v, TypeKind::Int8, I64),
        Values::F64(v) => Values::F64(v[..n].iter().map(|x| -x).collect()),
        _ => return Ok(None),
    };
    Ok(Some(Val::Col(Cow::Owned(Column {
        ty: c.ty,
        values,
        validity: c.validity.clone(),
    }))))
}
