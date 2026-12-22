//! Plan-time simplification as Postgres's `eval_const_expressions` does it,
//! so the executor reaches the same rows Postgres's executor reaches: a
//! strict operator with a null constant input is null without evaluating
//! the rest; `AND`, `OR`, `CASE`, `COALESCE` and `NULLIF` drop constant
//! arms; a subtree of constants is evaluated, and its error is the
//! statement's, raised before any row is read.

use std::cell::RefCell;

use super::{BinaryOp, Expr, Func, UnaryOp};
use crate::error::{Result, SqlState};
use crate::memory::{MemoryBudget, Reservation};
use crate::scalar::eval::{Env, eval_row};
use crate::types::{Datum, Field, SqlType, TypeKind};

impl Expr {
    /// Whether an expression over no columns calls a function or a cast that
    /// reads the session's settings, so that Postgres does not compute it
    /// while it plans.
    pub fn is_stable(&self) -> bool {
        let mut stable = false;
        self.visit(&mut |e| {
            stable |= match e {
                Expr::Func { func, .. } => func.is_stable(),
                Expr::Cast { arg, to } | Expr::AssignCast { arg, to } => arg
                    .ty(&[])
                    .is_ok_and(|from| stable_cast(from.kind, to.kind)),
                Expr::NullIf { left, right } => {
                    stable_null_if(left, right, &[]).unwrap_or_default()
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
            calls += usize::from(matches!(e, Expr::Func { func, .. } if func.is_volatile()));
        });
        calls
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
                let e = Expr::InList {
                    arg: Box::new(f(arg)?),
                    list: list.iter().map(f).collect::<Result<Vec<_>>>()?,
                    negated: *negated,
                };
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

fn is_const(e: &Expr) -> bool {
    matches!(e, Expr::Literal { .. })
}

fn children(e: &Expr) -> Vec<&Expr> {
    match e {
        Expr::Unary { arg, .. } | Expr::Cast { arg, .. } | Expr::AssignCast { arg, .. } => {
            vec![arg]
        }
        Expr::Binary { left, right, .. } | Expr::NullIf { left, right } => vec![left, right],
        Expr::Func { args, .. } => args.iter().collect(),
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
}

impl Default for Folding<'_> {
    fn default() -> Self {
        let budget = MemoryBudget::new(MAX_FOLDED);
        Folding {
            params: &[],
            kept: RefCell::new(budget.reservation()),
            budget,
        }
    }
}

impl Folding<'_> {
    /// The value of `e`, whose operands are constants; `e` itself, to run
    /// with the query, if there is no room for the value.
    fn value(&self, e: Expr, ty: SqlType) -> Result<Expr> {
        let env = Env {
            budget: Some(&self.budget),
            ..Env::default()
        };
        let value = eval_row(&e, &[], &env).and_then(|v| {
            let bytes = v.bytes().map_or(0, <[u8]>::len);
            self.kept.borrow_mut().grow(bytes)?;
            Ok(v)
        });
        match value {
            Ok(value) => Ok(Expr::Literal { value, ty }),
            Err(error) if error.state == SqlState::OutOfMemory => Ok(e),
            Err(error) => Err(error),
        }
    }
}

/// A call whose arguments are folded. One whose result depends on the
/// session runs with the query.
fn call(func: Func, args: Vec<Expr>, ty: SqlType, folding: &Folding<'_>) -> Result<Expr> {
    if func.is_strict() && args.iter().any(is_null) {
        return Ok(Expr::null(ty));
    }
    let constant = !func.is_stable() && args.iter().all(is_const);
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
    let text = |k| matches!(k, TypeKind::Text | TypeKind::Varchar | TypeKind::Bpchar);
    let time = |k| matches!(k, TypeKind::Time | TypeKind::TimeTz);
    let datetime = |k| k == TypeKind::Date || Func::rounding(k).is_some();
    let styled = (datetime(from) && !time(from))
        || matches!(from, TypeKind::Bytea | TypeKind::Float4 | TypeKind::Float8);
    (text(from) && datetime(to))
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

impl Expr {
    /// Rewrites every `IN` list as Postgres's parser does
    /// (`transformAExprIn`): when more than one element reads no column,
    /// those become one array comparison (`= ANY`, every element
    /// evaluated), and each element that reads a column becomes its own
    /// `=` (`<>` for `NOT IN`), joined by `OR` (`AND`) after it, evaluated
    /// lazily. The planner calls this when it lowers `IN`.
    pub fn lower_in_lists(&self) -> Expr {
        let mut e = self.clone();
        e.lower_in_place();
        e
    }

    fn lower_in_place(&mut self) {
        match self {
            Expr::Column(_) | Expr::Literal { .. } | Expr::Param { .. } | Expr::InitRef { .. } => {}
            Expr::Unary { arg, .. } | Expr::Cast { arg, .. } | Expr::AssignCast { arg, .. } => {
                arg.lower_in_place()
            }
            Expr::Binary { left, right, .. } | Expr::NullIf { left, right } => {
                left.lower_in_place();
                right.lower_in_place();
            }
            Expr::And(args) | Expr::Or(args) | Expr::Func { args, .. } | Expr::Coalesce(args) => {
                args.iter_mut().for_each(Expr::lower_in_place);
            }
            Expr::Case {
                operand,
                whens,
                otherwise,
            } => {
                operand
                    .iter_mut()
                    .chain(otherwise.iter_mut())
                    .for_each(|e| e.lower_in_place());
                for (w, t) in whens {
                    w.lower_in_place();
                    t.lower_in_place();
                }
            }
            Expr::InList { arg, list, negated } => {
                arg.lower_in_place();
                list.iter_mut().for_each(Expr::lower_in_place);
                let reads_columns = |e: &Expr| {
                    let mut c = false;
                    e.visit(&mut |x| c |= matches!(x, Expr::Column(_)));
                    c
                };
                let op = if *negated { BinaryOp::Ne } else { BinaryOp::Eq };
                let mut parts = Vec::new();
                let nonvars = list.iter().filter(|e| !reads_columns(e)).count();
                let singles: Vec<Expr> = if nonvars > 1 {
                    let (vars, consts): (Vec<Expr>, Vec<Expr>) =
                        list.drain(..).partition(|e| reads_columns(e));
                    parts.push(Expr::InList {
                        arg: arg.clone(),
                        list: consts,
                        negated: *negated,
                    });
                    vars
                } else {
                    // Every element its own comparison, in the order written.
                    std::mem::take(list)
                };
                for e in singles {
                    parts.push((**arg).clone().binary(op, e));
                }
                *self = match parts.len() {
                    1 => parts.pop().expect("one part"),
                    _ if *negated => Expr::And(parts),
                    _ => Expr::Or(parts),
                };
            }
        }
    }
}
