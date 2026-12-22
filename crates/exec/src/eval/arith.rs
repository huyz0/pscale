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
        (Val::Col(c), Val::Const(d, _)) if fixed(&c.values) => {
            let values = kernel(
                op,
                c.ty,
                Arg::Col(&c.values),
                Arg::K(&d),
                n,
                sel,
                c.validity.as_ref(),
            )?;
            Ok(owned(c.ty, values, c.validity.clone()))
        }
        (Val::Const(d, _), Val::Col(c)) if fixed(&c.values) => {
            let values = kernel(
                op,
                c.ty,
                Arg::K(&d),
                Arg::Col(&c.values),
                n,
                sel,
                c.validity.as_ref(),
            )?;
            Ok(owned(c.ty, values, c.validity.clone()))
        }
        (l, r) => {
            // `numeric` constants are broadcast: that kernel goes row by row.
            let a = as_col(l, n)?;
            let b = as_col(r, n)?;
            let validity = and_validity(a.validity.as_ref(), b.validity.as_ref());
            let values = kernel(
                op,
                a.ty,
                Arg::Col(&a.values),
                Arg::Col(&b.values),
                n,
                sel,
                validity.as_ref(),
            )?;
            Ok(owned(a.ty, values, validity))
        }
    }
}

fn owned(ty: SqlType, values: Values, validity: Option<Bitmap>) -> Val<'static> {
    Val::Col(Cow::Owned(Column {
        ty: SqlType::of(ty.kind),
        values,
        validity,
        charge: None,
    }))
}

/// Whether the dense kernels take a constant beside this column as is.
fn fixed(v: &Values) -> bool {
    matches!(
        v,
        Values::I16(_) | Values::I32(_) | Values::I64(_) | Values::F32(_) | Values::F64(_)
    )
}

/// One operand of a kernel: a column's values or a constant.
#[derive(Clone, Copy)]
enum Arg<'a> {
    Col(&'a Values),
    K(&'a Datum),
}

/// An operand as one physical type.
#[derive(Clone, Copy)]
enum Side<'a, T> {
    Col(&'a [T]),
    K(T),
}

impl<T: Copy> Side<'_, T> {
    #[inline]
    fn at(&self, i: usize) -> T {
        match self {
            Side::Col(v) => v[i],
            Side::K(x) => *x,
        }
    }
}

macro_rules! side {
    ($arg:expr, $variant:ident, $($pat:ident)|+, $n:expr) => {
        match $arg {
            Arg::Col(Values::$variant(v)) => Side::Col(&v[..$n]),
            $(Arg::K(Datum::$pat(x)) => Side::K(*x),)+
            _ => unreachable!("operands of one kind"),
        }
    };
}

fn as_col(v: Val<'_>, n: usize) -> Result<Cow<'_, Column>> {
    Ok(match v {
        Val::Col(c) => c,
        Val::Const(d, ty) => Cow::Owned(broadcast(&d, ty, n, Sel::All(n), None)?),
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

/// One dense pass of `f` over `n` rows of two operands into a new vector,
/// OR-ing the error flag `f` returns: no branch and no bounds check in the
/// loop, one loop per shape so each vectorizes.
#[inline]
fn dense<T: Copy, R: Copy + Default>(
    x: Side<'_, T>,
    y: Side<'_, T>,
    n: usize,
    f: impl Fn(T, T) -> (R, bool),
) -> (Vec<R>, bool) {
    let mut out = vec![R::default(); n];
    let mut bad = false;
    match (x, y) {
        (Side::Col(x), Side::Col(y)) => {
            for ((o, &a), &b) in out.iter_mut().zip(x).zip(y) {
                let (v, e) = f(a, b);
                *o = v;
                bad |= e;
            }
        }
        (Side::Col(x), Side::K(b)) => {
            for (o, &a) in out.iter_mut().zip(x) {
                let (v, e) = f(a, b);
                *o = v;
                bad |= e;
            }
        }
        (Side::K(a), Side::Col(y)) => {
            for (o, &b) in out.iter_mut().zip(y) {
                let (v, e) = f(a, b);
                *o = v;
                bad |= e;
            }
        }
        (Side::K(a), Side::K(b)) => {
            let (v, e) = f(a, b);
            out.fill(v);
            bad = e;
        }
    }
    (out, bad)
}

macro_rules! int_kernel {
    ($t:ty, $kind:expr, $op:expr, $x:expr, $y:expr, $n:expr, $sel:expr, $valid:expr) => {{
        let (x, y): (Side<'_, $t>, Side<'_, $t>) = ($x, $y);
        let n = $n;
        let (out, bad) = match $op {
            BinaryOp::Add => dense(x, y, n, |a: $t, b| a.overflowing_add(b)),
            BinaryOp::Sub => dense(x, y, n, |a: $t, b| a.overflowing_sub(b)),
            BinaryOp::Mul => dense(x, y, n, |a: $t, b| a.overflowing_mul(b)),
            // A zero divisor is replaced by 1 so the pass cannot trap, and
            // MIN % -1 is 0 as in Postgres.
            BinaryOp::Div => dense(x, y, n, |a: $t, b| {
                let (v, o) = a.overflowing_div(if b == 0 { 1 } else { b });
                (v, o | (b == 0))
            }),
            _ => dense(x, y, n, |a: $t, b| {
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
                ops::int_arith($op, $kind, i64::from(x.at(i)), i64::from(y.at(i))).map(|_| ())
            })?;
        }
        out
    }};
}

/// Whether `a op b` is an error in Postgres's float operators, written so
/// the pass over a column vectorizes; `ops::float_arith` and
/// `ops::float4_arith` are the reference.
macro_rules! float_bad {
    ($op:expr, $a:expr, $b:expr, $r:expr) => {{
        let (a, b, r) = ($a, $b, $r);
        let over = r.is_infinite() & a.is_finite();
        match $op {
            BinaryOp::Add | BinaryOp::Sub => over & b.is_finite(),
            BinaryOp::Mul => (over & b.is_finite()) | ((r == 0.0) & (a != 0.0) & (b != 0.0)),
            _ => ((b == 0.0) & !a.is_nan()) | over | ((r == 0.0) & (a != 0.0) & b.is_finite()),
        }
    }};
}

macro_rules! float_kernel {
    ($op:expr, $scalar:path, $x:expr, $y:expr, $n:expr, $sel:expr, $valid:expr) => {{
        let (x, y, n) = ($x, $y, $n);
        let (out, bad) = match $op {
            BinaryOp::Add => dense(x, y, n, |a, b| {
                (a + b, float_bad!(BinaryOp::Add, a, b, a + b))
            }),
            BinaryOp::Sub => dense(x, y, n, |a, b| {
                (a - b, float_bad!(BinaryOp::Sub, a, b, a - b))
            }),
            BinaryOp::Mul => dense(x, y, n, |a, b| {
                (a * b, float_bad!(BinaryOp::Mul, a, b, a * b))
            }),
            _ => dense(x, y, n, |a, b| {
                (a / b, float_bad!(BinaryOp::Div, a, b, a / b))
            }),
        };
        if bad {
            checked_rows($sel, $valid, |i| $scalar($op, x.at(i), y.at(i)).map(|_| ()))?;
        }
        out
    }};
}

fn kernel(
    op: BinaryOp,
    ty: SqlType,
    a: Arg<'_>,
    b: Arg<'_>,
    n: usize,
    sel: Sel<'_>,
    valid: Option<&Bitmap>,
) -> Result<Values> {
    // The physical type of the column operand (a date is `I32`, a
    // timestamp `I64`).
    let col = match (a, b) {
        (Arg::Col(v), _) | (_, Arg::Col(v)) => v,
        _ => unreachable!("one operand is a column"),
    };
    Ok(match col {
        Values::I16(_) => Values::I16(int_kernel!(
            i16,
            TypeKind::Int2,
            op,
            side!(a, I16, Int2, n),
            side!(b, I16, Int2, n),
            n,
            sel,
            valid
        )),
        Values::I32(_) => Values::I32(int_kernel!(
            i32,
            TypeKind::Int4,
            op,
            side!(a, I32, Int4, n),
            side!(b, I32, Int4, n),
            n,
            sel,
            valid
        )),
        Values::I64(_) => Values::I64(int_kernel!(
            i64,
            TypeKind::Int8,
            op,
            side!(a, I64, Int8, n),
            side!(b, I64, Int8, n),
            n,
            sel,
            valid
        )),
        Values::F32(_) => Values::F32(float_kernel!(
            op,
            ops::float4_arith,
            side!(a, F32, Float4, n),
            side!(b, F32, Float4, n),
            n,
            sel,
            valid
        )),
        Values::F64(_) => Values::F64(float_kernel!(
            op,
            ops::float_arith,
            side!(a, F64, Float8, n),
            side!(b, F64, Float8, n),
            n,
            sel,
            valid
        )),
        _ => match (a, b) {
            (Arg::Col(Values::Numeric(x)), Arg::Col(Values::Numeric(y))) => {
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
        },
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
        Values::F32(v) => Values::F32(v[..n].iter().map(|x| -x).collect()),
        Values::F64(v) => Values::F64(v[..n].iter().map(|x| -x).collect()),
        _ => return Ok(None),
    };
    Ok(Some(Val::Col(Cow::Owned(Column {
        ty: c.ty,
        values,
        validity: c.validity.clone(),
        charge: None,
    }))))
}

/// Whether [`widen`] has the cast.
pub(super) fn widens(from: TypeKind, to: TypeKind) -> bool {
    use TypeKind::{Float4, Float8, Int2, Int4, Int8};
    matches!(
        (from, to),
        (Int2, Int4 | Int8)
            | (Int4, Int8)
            | (Int2 | Int4 | Int8, Float4 | Float8)
            | (Float4, Float8)
    )
}

/// A cast that cannot fail: an integer to a wider integer (`int24`,
/// `int28`, `int48`) or to a float (`i4tof`, `i8tod` and the like, rounding
/// to nearest), or `ftod`. `None` for any other pair.
pub(super) fn widen(c: &Column, to: SqlType, n: usize) -> Option<Val<'static>> {
    macro_rules! map {
        ($v:expr, $variant:ident, $t:ty) => {
            Values::$variant($v[..n].iter().map(|&x| x as $t).collect())
        };
    }
    let values = match (&c.values, to.kind) {
        (Values::I16(v), TypeKind::Int4) => map!(v, I32, i32),
        (Values::I16(v), TypeKind::Int8) => map!(v, I64, i64),
        (Values::I32(v), TypeKind::Int8) => map!(v, I64, i64),
        (Values::I16(v), TypeKind::Float4) => map!(v, F32, f32),
        (Values::I32(v), TypeKind::Float4) => map!(v, F32, f32),
        (Values::I64(v), TypeKind::Float4) => map!(v, F32, f32),
        (Values::F32(v), TypeKind::Float8) => map!(v, F64, f64),
        (Values::I16(v), TypeKind::Float8) => map!(v, F64, f64),
        (Values::I32(v), TypeKind::Float8) => map!(v, F64, f64),
        (Values::I64(v), TypeKind::Float8) => map!(v, F64, f64),
        _ => return None,
    };
    Some(Val::Col(Cow::Owned(Column {
        ty: to,
        values,
        validity: c.validity.clone(),
        charge: None,
    })))
}
