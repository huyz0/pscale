//! Selection kernels: a predicate that is a fixed-width column compared
//! with a value that is one for the batch, or an `AND` of such, narrows the selection directly,
//! with no boolean column in between. A row is kept only where its value
//! is valid and the compare is true, which is what a filter keeps for
//! `false` and null alike. These compares cannot raise, so the order the
//! conjuncts run in changes nothing.

use std::borrow::Cow;

use crate::batch::{Batch, Bitmap, Sel, Values};
use crate::expr::{BinaryOp, Expr};
use crate::scalar::eval::{Env, eval_row, param};
use crate::types::Datum;

/// One `column op constant` the kernels take.
struct Test<'e> {
    col: usize,
    op: BinaryOp,
    value: Cow<'e, Datum>,
}

/// The value of `e` if it is one for every row and can be had without raising: what raises is
/// left to the general path, which knows whether a row asks for it.
pub(super) fn value<'e>(e: &'e Expr, env: &Env<'e>) -> Option<Cow<'e, Datum>> {
    match e {
        Expr::Column(_) => None,
        Expr::Literal { value, .. } => Some(Cow::Borrowed(value)),
        Expr::Param { index, .. } => param(env, *index).ok().map(Cow::Borrowed),
        Expr::InitRef { index, .. } if env.init.ready(*index) => {
            env.init.get(*index).ok().map(Cow::Owned)
        }
        Expr::Cast { arg, .. } if !matches!(value(arg, env)?.as_ref(), Datum::Null) => {
            eval_row(e, &[], env).ok().map(Cow::Owned)
        }
        _ => None,
    }
}

/// The predicate as compares the kernels take, or `None`.
fn tests<'e>(
    e: &'e Expr,
    batch: &Batch,
    env: &Env<'e>,
    out: &mut [Option<Test<'e>>; 8],
) -> Option<usize> {
    let one = |e: &'e Expr| -> Option<Test<'e>> {
        let Expr::Binary { op, left, right } = e else {
            return None;
        };
        if !matches!(
            op,
            BinaryOp::Eq | BinaryOp::Ne | BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge
        ) {
            return None;
        }
        let (col, value, op) = match (&**left, &**right) {
            (Expr::Column(i), e) => (*i, value(e, env)?, *op),
            (e, Expr::Column(i)) => (*i, value(e, env)?, flip(*op)),
            _ => return None,
        };
        let fits = match (&batch.columns[col].values, value.as_ref()) {
            (Values::I16(_), Datum::Int2(_))
            | (Values::I32(_), Datum::Int4(_) | Datum::Date(_))
            | (Values::I64(_), Datum::Int8(_) | Datum::Oid(_) | Datum::Word(..))
            | (Values::I64(_), Datum::Time(_) | Datum::Timestamp(_) | Datum::TimestampTz(_))
            | (Values::U128(_), Datum::Uuid(_) | Datum::TimeTz(_)) => true,
            (Values::F32(_), Datum::Float4(x)) => !x.is_nan(),
            (Values::F64(_), Datum::Float8(x)) => !x.is_nan(),
            _ => false,
        };
        fits.then_some(Test { col, op, value })
    };
    match e {
        Expr::And(args) if !args.is_empty() && args.len() <= out.len() => {
            for (slot, a) in out.iter_mut().zip(args) {
                *slot = Some(one(a)?);
            }
            Some(args.len())
        }
        _ => {
            out[0] = Some(one(e)?);
            Some(1)
        }
    }
}

fn flip(op: BinaryOp) -> BinaryOp {
    match op {
        BinaryOp::Lt => BinaryOp::Gt,
        BinaryOp::Le => BinaryOp::Ge,
        BinaryOp::Gt => BinaryOp::Lt,
        BinaryOp::Ge => BinaryOp::Le,
        o => o,
    }
}

/// Fills `out` with the rows of `sel` where `e` is true, if `e` is a shape
/// these kernels take; returns false, touching nothing, otherwise.
pub(super) fn try_select(
    e: &Expr,
    batch: &Batch,
    sel: Sel<'_>,
    env: &Env<'_>,
    out: &mut Vec<u32>,
) -> bool {
    let mut slots = [const { None }; 8];
    let Some(n) = tests(e, batch, env, &mut slots) else {
        return false;
    };
    out.clear();
    for (k, t) in slots[..n].iter().flatten().enumerate() {
        let c = &batch.columns[t.col];
        let first = if k == 0 { Some(sel) } else { None };
        run(t, &c.values, c.validity.as_ref(), first, out);
    }
    true
}

/// A float column's test. A NaN row is above every number (Postgres's
/// float order); the constant is not NaN.
macro_rules! floats {
    ($op:expr, $v:expr, $x:expr, $valid:expr, $first:expr, $out:expr) => {{
        let (v, x) = ($v, $x);
        match $op {
            BinaryOp::Eq => keep(v, $valid, $first, $out, |a| a == x),
            BinaryOp::Ne => keep(v, $valid, $first, $out, |a| a != x),
            BinaryOp::Lt => keep(v, $valid, $first, $out, |a| a < x),
            BinaryOp::Le => keep(v, $valid, $first, $out, |a| a <= x),
            BinaryOp::Gt => keep(v, $valid, $first, $out, |a| (a > x) | a.is_nan()),
            _ => keep(v, $valid, $first, $out, |a| (a >= x) | a.is_nan()),
        }
    }};
}

/// Applies one test: from `first` into `out` when given, else narrowing
/// `out` in place.
fn run(
    t: &Test<'_>,
    values: &Values,
    valid: Option<&Bitmap>,
    first: Option<Sel<'_>>,
    out: &mut Vec<u32>,
) {
    match (values, t.value.as_ref()) {
        (Values::I16(v), Datum::Int2(x)) => ints(t.op, v, *x, valid, first, out),
        (Values::I32(v), Datum::Int4(x) | Datum::Date(x)) => ints(t.op, v, *x, valid, first, out),
        (
            Values::I64(v),
            Datum::Int8(x)
            | Datum::Time(x)
            | Datum::Timestamp(x)
            | Datum::TimestampTz(x)
            | Datum::Word(_, x),
        ) => ints(t.op, v, *x, valid, first, out),
        (Values::I64(v), Datum::Oid(x)) => ints(t.op, v, i64::from(*x), valid, first, out),
        (Values::U128(v), Datum::Uuid(x)) => {
            ints(t.op, v, u128::from_be_bytes(*x), valid, first, out)
        }
        (Values::U128(v), Datum::TimeTz(x)) => ints(t.op, v, x.key(), valid, first, out),
        (Values::F32(v), Datum::Float4(x)) => floats!(t.op, v, *x, valid, first, out),
        (Values::F64(v), Datum::Float8(x)) => floats!(t.op, v, *x, valid, first, out),
        _ => unreachable!("checked by tests()"),
    }
}

fn ints<T: Copy + PartialOrd>(
    op: BinaryOp,
    v: &[T],
    x: T,
    valid: Option<&Bitmap>,
    first: Option<Sel<'_>>,
    out: &mut Vec<u32>,
) {
    match op {
        BinaryOp::Eq => keep(v, valid, first, out, |a| a == x),
        BinaryOp::Ne => keep(v, valid, first, out, |a| a != x),
        BinaryOp::Lt => keep(v, valid, first, out, |a| a < x),
        BinaryOp::Le => keep(v, valid, first, out, |a| a <= x),
        BinaryOp::Gt => keep(v, valid, first, out, |a| a > x),
        _ => keep(v, valid, first, out, |a| a >= x),
    }
}

/// Branch-free compaction: write every candidate, advance by the test.
#[inline]
fn keep<T: Copy>(
    v: &[T],
    valid: Option<&Bitmap>,
    first: Option<Sel<'_>>,
    out: &mut Vec<u32>,
    f: impl Fn(T) -> bool,
) {
    let pass = |i: usize| f(v[i]) & valid.is_none_or(|b| b.get(i));
    match first {
        Some(Sel::All(n)) => {
            out.resize(n, 0);
            let mut k = 0;
            match valid {
                // Dense: no bounds check on `v`, so it vectorizes.
                None => {
                    for (i, &a) in v[..n].iter().enumerate() {
                        out[k] = i as u32;
                        k += usize::from(f(a));
                    }
                }
                Some(_) => {
                    for i in 0..n {
                        out[k] = i as u32;
                        k += usize::from(pass(i));
                    }
                }
            }
            out.truncate(k);
        }
        Some(Sel::Some(s)) => {
            out.resize(s.len(), 0);
            let mut k = 0;
            for &i in s {
                out[k] = i;
                k += usize::from(pass(i as usize));
            }
            out.truncate(k);
        }
        None => {
            let mut k = 0;
            for j in 0..out.len() {
                let i = out[j];
                out[k] = i;
                k += usize::from(pass(i as usize));
            }
            out.truncate(k);
        }
    }
}

/// Appends the rows of `sel` where `v` is 1, branch-free.
pub(super) fn select_true(v: &[u8], sel: Sel<'_>, out: &mut Vec<u32>) {
    match sel {
        Sel::All(n) => {
            out.reserve(n);
            let mut k = out.len();
            // Branch-free compaction: write every index, advance by the bit.
            out.resize(k + n, 0);
            for (i, &b) in v[..n].iter().enumerate() {
                out[k] = i as u32;
                k += usize::from(b & 1);
            }
            out.truncate(k);
        }
        Sel::Some(s) => {
            let mut k = out.len();
            out.resize(k + s.len(), 0);
            for &i in s {
                out[k] = i;
                k += usize::from(v[i as usize] & 1);
            }
            out.truncate(k);
        }
    }
}
