//! Three-valued `AND`, `OR`, `NOT` and the `IS` tests.

use std::borrow::Cow;

use super::{Val, eval};
use crate::arrays::ArrayOp;
use crate::batch::{Batch, Bitmap, Column, Sel, Values};
use crate::error::Result;
use crate::expr::{Expr, UnaryOp};
use crate::scalar::eval::Env;
use crate::types::{Datum, SqlType};

/// A boolean column's value and validity at row `i`: `Some(b)` or null.
#[inline]
fn get(v: &Val<'_>, i: usize) -> Option<bool> {
    match v {
        Val::Const(Datum::Bool(b), _) => Some(*b),
        Val::Const(..) => None,
        Val::Col(c) => {
            let Values::Bool(x) = &c.values else {
                unreachable!("not boolean")
            };
            c.is_valid(i).then_some(x[i] != 0)
        }
    }
}

/// `AND` (`is_and`) or `OR` of the arguments, left to right: each later
/// argument is evaluated only on the rows the earlier ones left undecided,
/// so an arm after a deciding one never raises.
pub(super) fn and_or<'b>(
    args: &[Expr],
    is_and: bool,
    batch: &'b Batch,
    sel: Sel<'_>,
    env: &Env<'_>,
) -> Result<Val<'b>> {
    let n = batch.len;
    if args.len() > 1 && args[1..].iter().all(|a| !raises(a, env)) {
        return dense_and_or(args, is_and, batch, sel, env);
    }
    // The deciding value: false for AND, true for OR.
    let decide = !is_and;
    let mut value = vec![u8::from(is_and); n];
    let mut valid = Bitmap::all_set(n);
    let mut open: Vec<u32> = Vec::with_capacity(sel.len());
    sel.for_each(|i| open.push(i as u32));
    for a in args {
        if open.is_empty() {
            break;
        }
        let v = eval(a, batch, Sel::Some(&open), env)?;
        let mut still = Vec::with_capacity(open.len());
        for &i in &open {
            let i = i as usize;
            match get(&v, i) {
                Some(b) if b == decide => {
                    value[i] = u8::from(decide);
                    valid.set(i, true);
                }
                Some(_) => still.push(i as u32),
                None => {
                    valid.set(i, false);
                    still.push(i as u32);
                }
            }
        }
        open = still;
    }
    let validity = (!valid.all()).then_some(valid);
    Ok(Val::Col(Cow::Owned(Column {
        ty: SqlType::BOOL,
        values: Values::Bool(value),
        validity,
        charge: None,
    })))
}

/// Whether evaluating `e` can raise an error on some row: false only for
/// shapes whose kernels cannot fail (comparisons, `LIKE` with a constant
/// pattern free of escapes, boolean logic and null tests over columns and
/// constants). Conservative: anything else may raise.
pub(crate) fn raises(e: &Expr, env: &Env<'_>) -> bool {
    match e {
        Expr::Column(_) | Expr::Literal { .. } | Expr::Param { .. } => false,
        // A lazy init value not yet computed may raise when it is.
        Expr::InitRef { index, .. } => !env.init.ready(*index),
        Expr::Binary { op, left, right } if op.is_comparison() => {
            raises(left, env) || raises(right, env)
        }
        Expr::Binary { op, left, right } if op.is_pattern() => {
            let escape_free = matches!(&**right, Expr::Literal { value: Datum::Text(p), .. } if !p.contains('\\'));
            !escape_free || raises(left, env)
        }
        Expr::Array {
            op: ArrayOp::Any { test, .. },
            args,
            ..
        } if test.is_comparison() => args.iter().any(|a| raises(a, env)),
        Expr::And(args) | Expr::Or(args) => args.iter().any(|a| raises(a, env)),
        Expr::Unary { op, arg } if *op != UnaryOp::Neg => raises(arg, env),
        _ => true,
    }
}

/// `AND`/`OR` when no argument after the first can raise: every argument
/// runs over the whole selection and the results combine bytewise, which
/// gives the lazy form's answer because an unevaluated arm could only
/// have mattered through an error.
fn dense_and_or<'b>(
    args: &[Expr],
    is_and: bool,
    batch: &'b Batch,
    sel: Sel<'_>,
    env: &Env<'_>,
) -> Result<Val<'b>> {
    let n = batch.len;
    let mut value = vec![u8::from(is_and); n];
    // Rows already decided (false for AND, true for OR), and rows with a
    // null argument so far: both only when some argument has nulls.
    let mut nulls: Option<(Vec<u8>, Vec<u8>)> = None;
    for a in args {
        let v = eval(a, batch, sel, env)?;
        let (x, valid): (&[u8], Option<&Bitmap>) = match &v {
            Val::Col(c) => {
                let Values::Bool(x) = &c.values else {
                    unreachable!("not boolean")
                };
                (&x[..n], c.validity.as_ref())
            }
            Val::Const(Datum::Bool(b), _) => {
                if *b == is_and {
                    continue; // the neutral constant
                }
                // The deciding constant decides every row.
                return Ok(Val::Const(Datum::Bool(*b), SqlType::BOOL));
            }
            Val::Const(..) => {
                let (_, null) = start_nulls(&mut nulls, &value, is_and);
                null.iter_mut().for_each(|b| *b = 1);
                continue;
            }
        };
        match (valid, &mut nulls) {
            (None, None) => {
                if is_and {
                    value.iter_mut().zip(x).for_each(|(o, &b)| *o &= b);
                } else {
                    value.iter_mut().zip(x).for_each(|(o, &b)| *o |= b);
                }
            }
            _ => {
                let (decided, null) = start_nulls(&mut nulls, &value, is_and);
                for i in 0..n {
                    let ok = valid.is_none_or(|m| m.get(i));
                    let decides = ok && (x[i] != 0) != is_and;
                    decided[i] |= u8::from(decides);
                    null[i] |= u8::from(!ok);
                    if decides {
                        value[i] = u8::from(!is_and);
                    }
                }
            }
        }
    }
    let validity = nulls.map(|(decided, null)| {
        let mut m = Bitmap::all_set(n);
        for i in 0..n {
            if null[i] != 0 && decided[i] == 0 {
                m.set(i, false);
            }
        }
        m
    });
    Ok(Val::Col(Cow::Owned(Column {
        ty: SqlType::BOOL,
        values: Values::Bool(value),
        validity,
        charge: None,
    })))
}

/// The decided and null flags, created on the first null: a row the
/// bytewise passes already decided stays decided.
fn start_nulls<'a>(
    nulls: &'a mut Option<(Vec<u8>, Vec<u8>)>,
    value: &[u8],
    is_and: bool,
) -> &'a mut (Vec<u8>, Vec<u8>) {
    nulls.get_or_insert_with(|| {
        let decided = value
            .iter()
            .map(|&v| u8::from(v != u8::from(is_and)))
            .collect();
        (decided, vec![0; value.len()])
    })
}

/// `NOT`, `IS [NOT] NULL`, `IS [NOT] TRUE/FALSE`.
pub(super) fn unary(op: UnaryOp, v: Val<'_>, n: usize) -> Result<Val<'static>> {
    if let Val::Const(d, _) = &v {
        let out = match (op, d) {
            (UnaryOp::IsNull, _) => Datum::Bool(d.is_null()),
            (UnaryOp::IsNotNull, _) => Datum::Bool(!d.is_null()),
            (UnaryOp::Not, Datum::Null) => Datum::Null,
            (UnaryOp::Not, Datum::Bool(b)) => Datum::Bool(!b),
            _ => Datum::Bool(test(op, get(&v, 0))),
        };
        return Ok(Val::Const(out, SqlType::BOOL));
    }
    let Val::Col(c) = v else { unreachable!() };
    let (values, validity) = match op {
        UnaryOp::IsNull | UnaryOp::IsNotNull => {
            let want_null = op == UnaryOp::IsNull;
            let vals = (0..n)
                .map(|i| u8::from(c.is_valid(i) != want_null))
                .collect();
            (vals, None)
        }
        UnaryOp::Not => {
            let Values::Bool(x) = &c.values else {
                unreachable!("not boolean")
            };
            (x[..n].iter().map(|b| b ^ 1).collect(), c.validity.clone())
        }
        _ => {
            let vals = (0..n)
                .map(|i| u8::from(test(op, get(&Val::Col(Cow::Borrowed(&c)), i))))
                .collect();
            (vals, None)
        }
    };
    Ok(Val::Col(Cow::Owned(Column {
        ty: SqlType::BOOL,
        values: Values::Bool(values),
        validity,
        charge: None,
    })))
}

fn test(op: UnaryOp, v: Option<bool>) -> bool {
    match op {
        UnaryOp::IsTrue => v == Some(true),
        UnaryOp::IsNotTrue => v != Some(true),
        UnaryOp::IsFalse => v == Some(false),
        _ => v != Some(false),
    }
}
