//! The row-at-a-time evaluator: the vectorized kernels' twin and oracle.
//! Deliberately simple: one `Datum` at a time, Postgres's rules written out.

use super::Style;
pub use super::init::{Init, LazyValues};
use super::ops;
pub use super::patterns::Patterns;
use super::session::Session;
use crate::batch::Sel;
use crate::error::{ExecError, Result, SqlState};
use crate::eval::Val;
use crate::eval::room::Held;
use crate::expr::{BinaryOp, Expr, UnaryOp};
use crate::func::Func;
use crate::memory::MemoryBudget;
use crate::types::Datum;

/// What an expression reads besides its row: `$n` parameters and init values.
#[derive(Clone, Copy, Debug, Default)]
pub struct Env<'a> {
    /// `$1` is `params[0]`.
    pub params: &'a [Datum],
    /// The query's init values, computed or computed on first read.
    pub init: Init<'a>,
    /// The session's settings for reading and writing values as text.
    pub style: &'a Style,
    /// The transaction's start, in microseconds of UTC since 2000-01-01,
    /// for `now()` and its kin and for `now`, `today`, `yesterday` and
    /// `tomorrow` in input; `None` refuses them with `0A000`.
    pub now: Option<i64>,
    /// What volatile functions read; `None` refuses them with `0A000`.
    pub session: Option<&'a Session>,
    /// What large results are counted against; `None` counts nothing.
    pub budget: Option<&'a MemoryBudget>,
    /// The regular expressions the query has read; without it each call
    /// reads its own.
    pub patterns: Option<&'a Patterns>,
}

/// Evaluates `e` over one row.
pub fn eval_row(e: &Expr, row: &[Datum], env: &Env<'_>) -> Result<Datum> {
    Ok(match e {
        Expr::Column(i) => row[*i].clone(),
        Expr::Literal { value, .. } => value.clone(),
        Expr::Param { index, .. } => param(env, *index)?.clone(),
        Expr::InitRef { index, .. } => env.init.get(*index)?,
        Expr::Subplan { index, args, ty } => {
            // Values of any type: they are only handed over.
            let args = args
                .iter()
                .map(|(a, ty)| Ok(Val::Const(eval_row(a, row, env)?, *ty)));
            let args = args.collect::<Result<Vec<_>>>()?;
            let one = env.init.lazy(*index)?;
            match one.subplan(*index, &args, *ty, (1, Sel::All(1)))? {
                Val::Const(d, _) => d,
                Val::Col(c) => c.datum(0),
            }
        }
        Expr::Unary { op, arg } => {
            let v = eval_row(arg, row, env)?;
            match (op, &v) {
                (UnaryOp::IsNull, _) => Datum::Bool(v.is_null()),
                (UnaryOp::IsNotNull, _) => Datum::Bool(!v.is_null()),
                (UnaryOp::IsTrue, _) => Datum::Bool(v == Datum::Bool(true)),
                (UnaryOp::IsNotTrue, _) => Datum::Bool(v != Datum::Bool(true)),
                (UnaryOp::IsFalse, _) => Datum::Bool(v == Datum::Bool(false)),
                (UnaryOp::IsNotFalse, _) => Datum::Bool(v != Datum::Bool(false)),
                (_, Datum::Null) => Datum::Null,
                (UnaryOp::Not, Datum::Bool(b)) => Datum::Bool(!b),
                (UnaryOp::Neg, _) => ops::neg(&v)?,
                _ => panic!("{op:?} on {v:?}"),
            }
        }
        Expr::Binary { op, left, right } => {
            let mut held = Held::new(env.budget);
            let l = eval_row(left, row, env)?;
            held.keep(&l)?;
            let r = eval_row(right, row, env)?;
            held.keep(&r)?;
            match op {
                BinaryOp::IsDistinctFrom | BinaryOp::IsNotDistinctFrom => {
                    let same = match (l.is_null(), r.is_null()) {
                        (true, true) => true,
                        (false, false) => ops::cmp(&l, &r).is_eq(),
                        _ => false,
                    };
                    Datum::Bool(same == (*op == BinaryOp::IsNotDistinctFrom))
                }
                _ if l.is_null() || r.is_null() => Datum::Null,
                _ if op.is_comparison() => Datum::Bool(ops::compare(*op, ops::cmp(&l, &r))),
                _ => ops::binary(*op, &l, &r)?,
            }
        }
        Expr::And(args) => {
            // Left to right, stopping at the first false: an arm after a
            // false one is never evaluated, so its error is never raised.
            let mut saw_null = false;
            for a in args {
                match eval_row(a, row, env)? {
                    Datum::Bool(false) => return Ok(Datum::Bool(false)),
                    Datum::Null => saw_null = true,
                    _ => {}
                }
            }
            if saw_null {
                Datum::Null
            } else {
                Datum::Bool(true)
            }
        }
        Expr::Or(args) => {
            let mut saw_null = false;
            for a in args {
                match eval_row(a, row, env)? {
                    Datum::Bool(true) => return Ok(Datum::Bool(true)),
                    Datum::Null => saw_null = true,
                    _ => {}
                }
            }
            if saw_null {
                Datum::Null
            } else {
                Datum::Bool(false)
            }
        }
        Expr::Cast { arg, to } => match eval_row(arg, row, env)? {
            Datum::Null => Datum::Null,
            v => ops::cast(&v, *to, env)?,
        },
        Expr::AssignCast { arg, to } => match eval_row(arg, row, env)? {
            Datum::Null => Datum::Null,
            v => ops::assign_cast(&v, *to, env)?,
        },
        Expr::Func { func, args } => {
            let (vals, _held) = each(args, row, env)?;
            func.call(&vals, env)?
        }
        Expr::Array { op, args, ty } => {
            let (vals, _held) = each(args, row, env)?;
            op.call(&vals, *ty, env)?
        }
        Expr::Case {
            operand,
            whens,
            otherwise,
        } => {
            let subject = operand
                .as_ref()
                .map(|o| eval_row(o, row, env))
                .transpose()?;
            for (w, t) in whens {
                let wv = eval_row(w, row, env)?;
                let hit = match &subject {
                    Some(s) => !s.is_null() && !wv.is_null() && ops::cmp(s, &wv).is_eq(),
                    None => wv == Datum::Bool(true),
                };
                if hit {
                    return eval_row(t, row, env);
                }
            }
            match otherwise {
                Some(e) => eval_row(e, row, env)?,
                None => Datum::Null,
            }
        }
        Expr::InList { arg, list, negated } => {
            let a = eval_row(arg, row, env)?;
            // `x IN (..)` is `x = ANY (ARRAY[..])`: Postgres builds the whole
            // array first, so every element is evaluated and may raise.
            let (vals, _held) = each(list, row, env)?;
            if a.is_null() {
                return Ok(Datum::Null);
            }
            let mut saw_null = false;
            for v in vals {
                if v.is_null() {
                    saw_null = true;
                } else if ops::cmp(&a, &v).is_eq() {
                    return Ok(Datum::Bool(!negated));
                }
            }
            if saw_null {
                Datum::Null
            } else {
                Datum::Bool(*negated)
            }
        }
        Expr::Coalesce(args) => {
            for a in args {
                let v = eval_row(a, row, env)?;
                if !v.is_null() {
                    return Ok(v);
                }
            }
            Datum::Null
        }
        Expr::Extreme { greatest, args } => {
            let mut best = Datum::Null;
            for a in args {
                let v = eval_row(a, row, env)?;
                let better = || {
                    let order = ops::cmp(&v, &best);
                    if *greatest {
                        order.is_gt()
                    } else {
                        order.is_lt()
                    }
                };
                if !v.is_null() && (best.is_null() || better()) {
                    best = v;
                }
            }
            best
        }
        Expr::NullIf { left, right } => {
            let (l, r) = (eval_row(left, row, env)?, eval_row(right, row, env)?);
            let (Some(a), Some(b)) = (l.kind(), r.kind()) else {
                return Ok(l);
            };
            // Compared as the right's type, and returned as it is.
            let equal = match Func::comparable(a, b) {
                Some(f) => ops::cmp(&f.call(std::slice::from_ref(&l), env)?, &r).is_eq(),
                None => ops::cmp(&l, &r).is_eq(),
            };
            if equal { Datum::Null } else { l }
        }
    })
}

/// The value of each of `es`, and the memory they hold.
fn each<'a>(es: &[Expr], row: &[Datum], env: &Env<'a>) -> Result<(Vec<Datum>, Held<'a>)> {
    let mut held = Held::new(env.budget);
    let mut vals = Vec::with_capacity(es.len());
    for e in es {
        let v = eval_row(e, row, env)?;
        held.keep(&v)?;
        vals.push(v);
    }
    Ok((vals, held))
}

/// `$n`, or `42P02` when it was not supplied.
pub fn param<'a>(env: &Env<'a>, index: u32) -> Result<&'a Datum> {
    (index as usize)
        .checked_sub(1)
        .and_then(|i| env.params.get(i))
        .ok_or_else(|| {
            ExecError::new(
                SqlState::UndefinedParameter,
                format!("there is no parameter ${index}"),
            )
        })
}
