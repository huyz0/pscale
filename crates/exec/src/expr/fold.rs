//! Plan-time simplification as Postgres's `eval_const_expressions` does it,
//! so the executor reaches the same rows Postgres's executor reaches: a
//! strict operator with a null constant input is null without evaluating
//! the rest; `AND`, `OR`, `CASE`, `COALESCE` and `NULLIF` drop constant
//! arms; a subtree of constants is evaluated, and its error is the
//! statement's, raised before any row is read.

use std::cell::RefCell;

use super::in_list::{any_of_few, in_list};
use super::{BinaryOp, Expr, Func, UnaryOp};
use crate::error::{Result, SqlState};
use crate::memory::{MemoryBudget, Reservation};
use crate::scalar::eval::{Env, Patterns, eval_row};
use crate::types::{Datum, Field, SqlType, TypeKind};

impl Expr {
    /// Whether an expression over no columns calls a function or a cast that
    /// reads the session's settings, so that Postgres does not compute it
    /// while it plans.
    pub fn is_stable(&self) -> bool {
        self.reads_settings(&[], false)
    }

    /// The same of one over `input`; true too if there is no telling yet, because a constant is not
    /// known or something has no type.
    pub(crate) fn reads_session(&self, input: &[Field]) -> bool {
        self.reads_settings(input, true)
    }

    fn reads_settings(&self, input: &[Field], unknown: bool) -> bool {
        let mut stable = false;
        self.visit(&mut |e| {
            stable |= match e {
                Expr::Func { func, args } => {
                    stable_call(*func, args) || (unknown && may_read_zone(*func, args))
                }
                Expr::Array { op, .. } => op.is_stable(),
                Expr::Cast { arg, to } | Expr::AssignCast { arg, to } => arg
                    .ty(input)
                    .map_or(unknown, |from| stable_cast(from.kind, to.kind)),
                Expr::NullIf { left, right } => {
                    stable_null_if(left, right, input).unwrap_or(unknown)
                }
                _ => false,
            }
        });
        stable
    }

    /// How many calls it has of functions that may give another value each
    /// time, so that it is computed for every row it is asked for.
    pub fn volatile_calls(&self) -> usize {
        let mut calls = 0;
        self.visit(&mut |e| {
            calls += usize::from(match e {
                Expr::Func { func, .. } => func.is_volatile(),
                Expr::Array { op, .. } => op.is_volatile(),
                _ => false,
            });
        });
        calls
    }

    /// Whether it calls a function that [acts](crate::func::Func::acts).
    pub(crate) fn acts(&self) -> bool {
        let mut acts = false;
        self.visit(&mut |e| acts |= matches!(e, Expr::Func { func, .. } if func.acts()));
        acts
    }

    /// Whether it has any.
    pub fn is_volatile(&self) -> bool {
        self.volatile_calls() > 0
    }

    /// The simplified expression over `input`. `Param` stays a parameter
    /// (a generic plan); the planner substitutes a custom plan's values
    /// first if it wants them folded.
    pub fn fold(&self, input: &[Field]) -> Result<Expr> {
        self.fold_in(input, &Folding::default())
    }

    /// Raises what computing the constant parts of an expression over no
    /// columns raises, with `params` among them: for one that waits for the
    /// session's settings, the errors Postgres raises while it plans.
    pub fn check_constants(&self, params: &[Datum]) -> Result<()> {
        let folding = Folding {
            params,
            ..Folding::default()
        };
        self.fold_in(&[], &folding).map(|_| ())
    }

    /// [`Expr::fold`] as part of a plan, whose expressions share `folding`.
    pub fn fold_in(&self, input: &[Field], folding: &Folding<'_>) -> Result<Expr> {
        let ty = self.ty(input)?;
        let f = |e: &Expr| e.fold_in(input, folding);
        Ok(match self {
            Expr::Param { index, ty } => {
                let value = (*index as usize)
                    .checked_sub(1)
                    .and_then(|i| folding.params.get(i));
                value.map_or_else(
                    || self.clone(),
                    |v| Expr::Literal {
                        value: v.clone(),
                        ty: *ty,
                    },
                )
            }
            Expr::Column(_) | Expr::Literal { .. } | Expr::InitRef { .. } => self.clone(),
            Expr::Subplan { index, args, ty } => {
                let args = args.iter().map(|(a, ty)| Ok((f(a)?, *ty)));
                Expr::Subplan {
                    index: *index,
                    args: args.collect::<Result<_>>()?,
                    ty: *ty,
                }
            }
            Expr::Unary { op, arg } => {
                let a = f(arg)?;
                let strict = matches!(op, UnaryOp::Neg | UnaryOp::Not);
                rebuild(
                    Expr::Unary {
                        op: *op,
                        arg: Box::new(a),
                    },
                    strict,
                    ty,
                    folding,
                )?
            }
            Expr::Binary { op, left, right } => {
                let (l, r) = (f(left)?, f(right)?);
                let strict = !matches!(op, BinaryOp::IsDistinctFrom | BinaryOp::IsNotDistinctFrom);
                rebuild(
                    Expr::Binary {
                        op: *op,
                        left: Box::new(l),
                        right: Box::new(r),
                    },
                    strict,
                    ty,
                    folding,
                )?
            }
            Expr::Cast { arg, to } | Expr::AssignCast { arg, to } => {
                let a = f(arg)?;
                let stable = stable_cast(a.ty(input)?.kind, to.kind);
                let (arg, to) = (Box::new(a), *to);
                // Only a target with a length tells the two casts apart.
                let e = if matches!(self, Expr::Cast { .. }) || !to.has_length() {
                    Expr::Cast { arg, to }
                } else {
                    Expr::AssignCast { arg, to }
                };
                if stable {
                    // A stable function folds only a null input away.
                    if children(&e).iter().any(|k| is_null(k)) {
                        Expr::null(ty)
                    } else {
                        e
                    }
                } else {
                    rebuild(e, true, ty, folding)?
                }
            }
            Expr::Func { func, args } => {
                let args = args.iter().map(f).collect::<Result<Vec<_>>>()?;
                call(*func, args, ty, folding)?
            }
            Expr::Array { op, args, ty } => {
                let mut args = args.iter().map(f).collect::<Result<Vec<_>>>()?;
                if let Some(e) = any_of_few(op, &mut args, input)? {
                    return Ok(e);
                }
                let (strict, stable) = (op.is_strict(), op.is_stable());
                let op = op.clone();
                let e = Expr::Array { op, args, ty: *ty };
                match stable {
                    true if strict && children(&e).into_iter().any(is_null) => Expr::null(*ty),
                    true => e,
                    false => rebuild(e, strict, *ty, folding)?,
                }
            }
            Expr::And(args) | Expr::Or(args) => {
                let is_and = matches!(self, Expr::And(_));
                bool_args(args, is_and, input, folding)?
            }
            Expr::Case {
                operand,
                whens,
                otherwise,
            } => case(operand.as_deref(), whens, otherwise.as_deref(), ty, &f)?,
            Expr::InList { arg, list, negated } => {
                let list = list.iter().map(f).collect::<Result<Vec<_>>>()?;
                let e = in_list(f(arg)?, list, *negated, input, folding)?;
                rebuild(e, false, ty, folding)?
            }
            Expr::Coalesce(args) => {
                let mut kept = Vec::new();
                for a in args {
                    let a = f(a)?;
                    match &a {
                        Expr::Literal {
                            value: Datum::Null, ..
                        } => continue,
                        Expr::Literal { .. } => {
                            kept.push(a);
                            break;
                        }
                        _ => kept.push(a),
                    }
                }
                match kept.len() {
                    0 => Expr::null(ty),
                    1 => kept.pop().expect("one argument"),
                    _ => Expr::Coalesce(kept),
                }
            }
            Expr::Extreme { greatest, args } => {
                let args = args.iter().map(f).collect::<Result<Vec<_>>>()?;
                let greatest = *greatest;
                rebuild(Expr::Extreme { greatest, args }, false, ty, folding)?
            }
            Expr::NullIf { left, right } => {
                let (l, r) = (f(left)?, f(right)?);
                if is_null(&l) || is_null(&r) {
                    l
                } else if stable_null_if(&l, &r, input)? {
                    Expr::NullIf {
                        left: Box::new(l),
                        right: Box::new(r),
                    }
                } else {
                    rebuild(
                        Expr::NullIf {
                            left: Box::new(l),
                            right: Box::new(r),
                        },
                        false,
                        ty,
                        folding,
                    )?
                }
            }
        })
    }
}

fn is_null(e: &Expr) -> bool {
    matches!(
        e,
        Expr::Literal {
            value: Datum::Null,
            ..
        }
    )
}

pub(super) fn is_const(e: &Expr) -> bool {
    matches!(e, Expr::Literal { .. })
}

fn children(e: &Expr) -> Vec<&Expr> {
    match e {
        Expr::Unary { arg, .. } | Expr::Cast { arg, .. } | Expr::AssignCast { arg, .. } => {
            vec![arg]
        }
        Expr::Binary { left, right, .. } | Expr::NullIf { left, right } => vec![left, right],
        Expr::Func { args, .. } | Expr::Array { args, .. } | Expr::Extreme { args, .. } => {
            args.iter().collect()
        }
        Expr::InList { arg, list, .. } => std::iter::once(&**arg).chain(list).collect(),
        _ => vec![],
    }
}

/// What a plan's folded constants may take in all.
const MAX_FOLDED: usize = 1 << 20;

/// What the folding of one plan's expressions shares: the memory for the
/// constants it makes, and values for its parameters, if they are known.
pub struct Folding<'a> {
    params: &'a [Datum],
    budget: MemoryBudget,
    kept: RefCell<Reservation>,
    patterns: Patterns,
}

impl Default for Folding<'_> {
    fn default() -> Self {
        let budget = MemoryBudget::new(MAX_FOLDED);
        Folding {
            params: &[],
            kept: RefCell::new(budget.reservation()),
            patterns: Patterns::brief(),
            budget,
        }
    }
}

impl Folding<'_> {
    /// The value of `e`, whose operands are constants; `e` itself, to run
    /// with the query, if there is no room for the value or
    /// a regular expression takes long to match.
    pub(super) fn value(&self, e: Expr, ty: SqlType) -> Result<Expr> {
        let env = Env {
            budget: Some(&self.budget),
            patterns: Some(&self.patterns),
            ..Env::default()
        };
        let value = eval_row(&e, &[], &env).and_then(|v| {
            let bytes = v.bytes().map_or(0, <[u8]>::len);
            self.kept.borrow_mut().grow(bytes)?;
            Ok(v)
        });
        // They would take the room of the constants.
        self.patterns.forget();
        match value {
            Ok(value) => Ok(Expr::Literal { value, ty }),
            Err(error) if error.state == SqlState::OutOfMemory => Ok(e),
            Err(error) => Err(error),
        }
    }
}

/// Whether what a call gives depends on the session.
fn stable_call(func: Func, args: &[Expr]) -> bool {
    func.is_stable()
        || matches!(args, [_, Expr::Literal { value, .. }, ..] if func.reads_zone(value))
}

/// Whether it may with another path than the one it has now: with one that cannot be read there is no
/// telling.
fn may_read_zone(func: Func, args: &[Expr]) -> bool {
    !matches!(args, [_, Expr::Literal { .. }, ..]) && func.reads_zone(&Datum::JsonPath("".into()))
}

/// A call whose arguments are folded. One whose result depends on the
/// session runs with the query.
fn call(func: Func, args: Vec<Expr>, ty: SqlType, folding: &Folding<'_>) -> Result<Expr> {
    if func.is_strict() && args.iter().any(is_null) {
        return Ok(Expr::null(ty));
    }
    let constant = !stable_call(func, &args) && args.iter().all(is_const);
    let e = Expr::Func { func, args };
    if constant {
        folding.value(e, ty)
    } else {
        Ok(e)
    }
}

/// Casts from text to a date or time type are stable in Postgres, and all
/// but those of `time` and `timetz` to it (they read DateStyle), so the
/// planner leaves a constant one unevaluated; so are those between them
/// that read the time zone. `byteaout`, `float4out` and `float8out`,
/// which Postgres folds as the session's `bytea_output` and
/// `extra_float_digits` have it, wait for the session too. Every
/// other executed cast is immutable.
fn stable_cast(from: TypeKind, to: TypeKind) -> bool {
    match (from.element(), to.element()) {
        (Some(a), Some(b)) => return stable_cast(a, b),
        // `array_in` and `array_out` are stable only for what an element's are.
        (Some(a), None) => return stable_cast(a, to),
        (None, Some(b)) => return stable_cast(from, b),
        (None, None) => {}
    }
    let text = |k| {
        matches!(
            k,
            TypeKind::Text | TypeKind::Varchar | TypeKind::Bpchar | TypeKind::Name
        )
    };
    let time = |k| matches!(k, TypeKind::Time | TypeKind::TimeTz);
    let datetime = |k| k == TypeKind::Date || Func::rounding(k).is_some();
    let styled = (datetime(from) && !time(from))
        || from.is_reg()
        || matches!(from, TypeKind::Bytea | TypeKind::Float4 | TypeKind::Float8);
    (text(from) && (datetime(to) || to.is_reg()))
        || (styled && text(to))
        || Func::casting(from, to).is_some_and(Func::is_stable)
}

/// Whether `NULLIF` converts its left side by the session's zone.
fn stable_null_if(left: &Expr, right: &Expr, input: &[Field]) -> Result<bool> {
    let (from, to) = (left.ty(input)?.kind, right.ty(input)?.kind);
    Ok(Func::comparable(from, to).is_some_and(Func::is_stable))
}

/// A node whose children are folded: null if strict with a null constant
/// child, its value if every child is constant, else itself.
fn rebuild(e: Expr, strict: bool, ty: SqlType, folding: &Folding<'_>) -> Result<Expr> {
    let kids = children(&e);
    if strict && kids.iter().any(|k| is_null(k)) {
        return Ok(Expr::null(ty));
    }
    if kids.iter().all(|k| is_const(k)) {
        return folding.value(e, ty);
    }
    Ok(e)
}

/// `simplify_and_arguments` / `simplify_or_arguments`: nested arms
/// flattened, the neutral constant dropped, the deciding one decides.
fn bool_args(args: &[Expr], is_and: bool, input: &[Field], folding: &Folding<'_>) -> Result<Expr> {
    let decide = !is_and;
    let mut kept = Vec::new();
    let mut have_null = false;
    let mut pending: Vec<Expr> = args.to_vec();
    pending.reverse();
    while let Some(a) = pending.pop() {
        let a = a.fold_in(input, folding)?;
        match &a {
            Expr::And(inner) if is_and => pending.extend(inner.iter().rev().cloned()),
            Expr::Or(inner) if !is_and => pending.extend(inner.iter().rev().cloned()),
            Expr::Literal {
                value: Datum::Bool(b),
                ..
            } if *b == decide => {
                return Ok(Expr::lit(Datum::Bool(decide)));
            }
            Expr::Literal {
                value: Datum::Bool(_),
                ..
            } => {}
            Expr::Literal { .. } => have_null = true,
            _ => kept.push(a),
        }
    }
    if have_null {
        kept.push(Expr::null(SqlType::BOOL));
    }
    Ok(match kept.len() {
        0 => Expr::lit(Datum::Bool(!decide)),
        1 => kept.pop().expect("one argument"),
        _ if is_and => Expr::And(kept),
        _ => Expr::Or(kept),
    })
}

/// `CASE`: a constant false or null `WHEN` is dropped, a constant true one
/// ends the list as the `ELSE`; with no `WHEN` left, the `ELSE`.
fn case(
    operand: Option<&Expr>,
    whens: &[(Expr, Expr)],
    otherwise: Option<&Expr>,
    ty: SqlType,
    fold: &impl Fn(&Expr) -> Result<Expr>,
) -> Result<Expr> {
    let operand = operand.map(fold).transpose()?;
    let mut kept = Vec::new();
    let mut default = None;
    for (w, t) in whens {
        let w = fold(w)?;
        let test = match &operand {
            Some(o) if is_const(o) && is_const(&w) => {
                let eq = o.clone().binary(BinaryOp::Eq, w.clone());
                Some(eval_row(&eq, &[], &Env::default())?)
            }
            None if is_const(&w) => match &w {
                Expr::Literal { value, .. } => Some(value.clone()),
                _ => None,
            },
            _ => None,
        };
        match test {
            Some(Datum::Bool(true)) => {
                default = Some(fold(t)?);
                break;
            }
            Some(_) => {}
            None => kept.push((w, fold(t)?)),
        }
    }
    let default = match default {
        Some(d) => Some(d),
        None => otherwise.map(fold).transpose()?,
    };
    if kept.is_empty() {
        return Ok(default.unwrap_or_else(|| Expr::null(ty)));
    }
    Ok(Expr::Case {
        operand: operand.map(Box::new),
        whens: kept,
        otherwise: default.map(Box::new),
    })
}
