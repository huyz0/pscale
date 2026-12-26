//! Typing of expressions against an input schema, with Postgres's operator rules.

use super::{BinaryOp, Expr, Func, UnaryOp};
use crate::error::{ExecError, Result, SqlState};
use crate::types::{Datum, Field, SqlType, TypeKind};

impl Expr {
    /// The result type over an input schema, or the error the planner
    /// should have caught: `42703`, `42804`, `42883`.
    pub fn ty(&self, input: &[Field]) -> Result<SqlType> {
        match self {
            Expr::Column(i) => input.get(*i).map(|f| f.ty).ok_or_else(|| {
                ExecError::new(
                    SqlState::UndefinedColumn,
                    format!("column {i} is past the input's {} columns", input.len()),
                )
            }),
            Expr::Literal { value, ty } => {
                if value.fits(*ty) {
                    Ok(*ty)
                } else {
                    Err(mismatch(format!("literal {value:?} is not of type {ty}")))
                }
            }
            Expr::Param { ty, .. } | Expr::InitRef { ty, .. } => Ok(*ty),
            Expr::Subplan { args, ty, .. } => {
                for (a, want) in args {
                    let is = a.ty(input)?;
                    if !is.same_kind(*want) {
                        return Err(mismatch("a subquery reads a value of another type".into()));
                    }
                }
                Ok(*ty)
            }
            Expr::Unary { op, arg } => {
                let t = arg.ty(input)?;
                match op {
                    UnaryOp::Neg if t.kind.is_numeric() => Ok(SqlType::of(t.kind)),
                    UnaryOp::Neg => Err(undefined_op("-", &[t])),
                    UnaryOp::IsNull | UnaryOp::IsNotNull => Ok(SqlType::BOOL),
                    _ => expect_bool(t).map(|()| SqlType::BOOL),
                }
            }
            Expr::Binary { op, left, right } => binary_type(*op, left.ty(input)?, right.ty(input)?),
            Expr::And(args) | Expr::Or(args) => {
                for a in args {
                    expect_bool(a.ty(input)?)?;
                }
                Ok(SqlType::BOOL)
            }
            Expr::Cast { arg, to } | Expr::AssignCast { arg, to } => {
                let from = arg.ty(input)?;
                if can_cast(from.kind, to.kind) {
                    Ok(*to)
                } else {
                    Err(ExecError::new(
                        SqlState::FeatureNotSupported,
                        format!("cast from {from} to {to} is not supported"),
                    ))
                }
            }
            Expr::Func { func, args } => {
                let tys = args
                    .iter()
                    .map(|a| a.ty(input))
                    .collect::<Result<Vec<_>>>()?;
                func_type(*func, &tys)
            }
            Expr::Array { op, args, ty } => {
                let tys = args.iter().map(|a| a.ty(input));
                match op.takes(&tys.collect::<Result<Vec<_>>>()?, *ty) {
                    true => Ok(*ty),
                    false => Err(mismatch(format!("{op:?} does not give {ty} on these"))),
                }
            }
            Expr::Case {
                operand,
                whens,
                otherwise,
            } => {
                let operand_ty = operand.as_ref().map(|o| o.ty(input)).transpose()?;
                let mut result: Option<SqlType> = None;
                for (when, then) in whens {
                    let w = when.ty(input)?;
                    match operand_ty {
                        Some(o) => {
                            binary_type(BinaryOp::Eq, o, w)?;
                        }
                        None => expect_bool(w)?,
                    }
                    unify(&mut result, then, input)?;
                }
                match otherwise {
                    Some(e) => unify(&mut result, e, input)?,
                    // The null in its place has no modifier.
                    None => result.iter_mut().for_each(|ty| ty.typmod = -1),
                }
                result.ok_or_else(|| mismatch("CASE has no WHEN".to_string()))
            }
            Expr::InList { arg, list, .. } => {
                let a = arg.ty(input)?;
                for e in list {
                    binary_type(BinaryOp::Eq, a, e.ty(input)?)?;
                }
                Ok(SqlType::BOOL)
            }
            Expr::Coalesce(args) | Expr::Extreme { args, .. } => {
                let mut result = None;
                for a in args {
                    unify(&mut result, a, input)?;
                }
                result.ok_or_else(|| mismatch("no arguments to choose from".to_string()))
            }
            Expr::NullIf { left, right } => {
                let (l, r) = (left.ty(input)?, right.ty(input)?);
                if Func::comparable(l.kind, r.kind).is_none() {
                    binary_type(BinaryOp::Eq, l, r)?;
                }
                Ok(l)
            }
        }
    }

    /// Whether the result may be null over this input. Conservative: true
    /// unless the expression cannot yield null.
    pub fn nullable(&self, input: &[Field]) -> bool {
        match self {
            Expr::Column(i) => input.get(*i).is_none_or(|f| f.nullable),
            Expr::Literal { value, .. } => value.is_null(),
            Expr::Param { .. } | Expr::InitRef { .. } | Expr::Subplan { .. } => true,
            Expr::Unary { op, arg } => match op {
                UnaryOp::Neg | UnaryOp::Not => arg.nullable(input),
                _ => false,
            },
            Expr::Binary { op, left, right } => match op {
                BinaryOp::IsDistinctFrom | BinaryOp::IsNotDistinctFrom => false,
                _ => left.nullable(input) || right.nullable(input),
            },
            Expr::Func { func, args } => {
                func.may_be_null() || args.iter().any(|a| a.nullable(input))
            }
            Expr::Array { op, args, .. } => {
                let null = || args.iter().any(|a| a.nullable(input));
                op.may_be_null() || (op.is_strict() && null())
            }
            Expr::And(args) | Expr::Or(args) => args.iter().any(|a| a.nullable(input)),
            Expr::Cast { arg, .. } | Expr::AssignCast { arg, .. } => arg.nullable(input),
            Expr::Case {
                whens, otherwise, ..
            } => {
                otherwise.as_ref().is_none_or(|e| e.nullable(input))
                    || whens.iter().any(|(_, t)| t.nullable(input))
            }
            Expr::InList { arg, list, .. } => {
                arg.nullable(input) || list.iter().any(|e| e.nullable(input))
            }
            Expr::Coalesce(args) | Expr::Extreme { args, .. } => {
                args.iter().all(|a| a.nullable(input))
            }
            Expr::NullIf { .. } => true,
        }
    }
}

impl Expr {
    /// [`Self::ty`] of what was checked already, where that needs no look at conditions: `column` gives
    /// the types of the input's columns.
    pub(crate) fn plain_ty(&self, column: &dyn Fn(usize) -> SqlType) -> Option<SqlType> {
        match self {
            Expr::Column(i) => Some(column(*i)),
            Expr::Literal { ty, .. } | Expr::Param { ty, .. } | Expr::InitRef { ty, .. } => {
                Some(*ty)
            }
            Expr::Binary { op, left, right } => {
                binary_type(*op, left.plain_ty(column)?, right.plain_ty(column)?).ok()
            }
            Expr::Case {
                whens,
                otherwise: Some(otherwise),
                ..
            } => {
                let ty = otherwise.plain_ty(column)?;
                let same = |(_, then): &(Expr, Expr)| then.plain_ty(column) == Some(ty);
                whens.iter().all(same).then_some(ty)
            }
            _ => None,
        }
    }
}

pub(super) fn mismatch(message: String) -> ExecError {
    ExecError::new(SqlState::DatatypeMismatch, message)
}

/// Postgres's message: `boolean + date`, or `- boolean` for a prefix one.
fn undefined_op(op: &str, tys: &[SqlType]) -> ExecError {
    let shown = match tys {
        [l, r] => format!("{l} {op} {r}"),
        _ => {
            let names: Vec<String> = tys.iter().map(ToString::to_string).collect();
            format!("{op} {}", names.join(" "))
        }
    };
    ExecError::new(
        SqlState::UndefinedFunction,
        format!("operator does not exist: {shown}"),
    )
}

pub(super) fn expect_bool(t: SqlType) -> Result<()> {
    if t.kind == TypeKind::Bool {
        Ok(())
    } else {
        Err(mismatch(format!(
            "argument must be type boolean, not type {t}"
        )))
    }
}

/// Folds one more branch's type into a `CASE` or `COALESCE` result: every
/// branch has the same kind, except a null literal, which takes any.
fn unify(result: &mut Option<SqlType>, e: &Expr, input: &[Field]) -> Result<()> {
    let t = e.ty(input)?;
    let is_null_lit = matches!(
        e,
        Expr::Literal {
            value: Datum::Null,
            ..
        }
    );
    match result {
        None => *result = Some(t),
        Some(r) if r.kind == t.kind || comparable(r.kind, t.kind) => {
            if r.kind != t.kind && !is_null_lit {
                *r = SqlType::TEXT;
            } else if r.typmod != t.typmod && !is_null_lit {
                // `select_common_typmod`: a typmod survives only if every input has it.
                r.typmod = -1;
            }
        }
        Some(_) if is_null_lit => {}
        Some(r) => {
            return Err(mismatch(format!(
                "CASE/COALESCE types {r} and {t} cannot be matched"
            )));
        }
    }
    Ok(())
}

/// Kinds a comparison accepts on its two sides: equal kinds, or two string kinds.
fn comparable(a: TypeKind, b: TypeKind) -> bool {
    (a == b && a.is_comparable()) || (a.is_string() && b.is_string())
}

pub(crate) fn binary_type(op: BinaryOp, l: SqlType, r: SqlType) -> Result<SqlType> {
    if op.is_comparison() {
        let orders = matches!(
            op,
            BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge
        );
        return if comparable(l.kind, r.kind) {
            match orders && l.kind.is_array() && !l.kind.is_ordered() {
                true => Err(l.kind.lacks("a comparison function")),
                false => Ok(SqlType::BOOL),
            }
        } else if l.kind.is_array() && l.kind == r.kind {
            // An operator of all arrays, which finds its elements to have none.
            l.kind.need(match op {
                BinaryOp::Eq | BinaryOp::Ne => "an equality operator",
                _ => "a comparison function",
            })?;
            Ok(SqlType::BOOL)
        } else {
            Err(undefined_op(op_symbol(op), &[l, r]))
        };
    }
    if op.is_pattern() {
        return if l.kind.is_string() && r.kind.is_string() {
            Ok(SqlType::BOOL)
        } else {
            Err(undefined_op(op_symbol(op), &[l, r]))
        };
    }
    if op == BinaryOp::Concat {
        return if l.kind == TypeKind::Bytea && r.kind == TypeKind::Bytea {
            Ok(SqlType::of(TypeKind::Bytea))
        } else if l.kind.is_string() && r.kind.is_string() {
            Ok(SqlType::TEXT)
        } else {
            Err(undefined_op("||", &[l, r]))
        };
    }
    let ok = l.kind == r.kind
        && l.kind.is_numeric()
        && !(op == BinaryOp::Mod && matches!(l.kind, TypeKind::Float4 | TypeKind::Float8));
    if ok {
        Ok(SqlType::of(l.kind))
    } else {
        Err(undefined_op(op_symbol(op), &[l, r]))
    }
}

fn op_symbol(op: BinaryOp) -> &'static str {
    match op {
        BinaryOp::Eq => "=",
        BinaryOp::Ne => "<>",
        BinaryOp::Lt => "<",
        BinaryOp::Le => "<=",
        BinaryOp::Gt => ">",
        BinaryOp::Ge => ">=",
        BinaryOp::IsDistinctFrom => "IS DISTINCT FROM",
        BinaryOp::IsNotDistinctFrom => "IS NOT DISTINCT FROM",
        BinaryOp::Add => "+",
        BinaryOp::Sub => "-",
        BinaryOp::Mul => "*",
        BinaryOp::Div => "/",
        BinaryOp::Mod => "%",
        BinaryOp::Concat => "||",
        BinaryOp::Like => "~~",
        BinaryOp::NotLike => "!~~",
        BinaryOp::ILike => "~~*",
        BinaryOp::NotILike => "!~~*",
    }
}

/// Whether the executor has a cast between the two kinds (the same kind is
/// always one: a typmod change).
pub fn can_cast(from: TypeKind, to: TypeKind) -> bool {
    use TypeKind::{Bool, Float4, Float8, Int2, Int4, Int8, Json, Jsonb, Numeric};
    if from == to || (from.is_string() && to.is_string()) {
        return true;
    }
    if let (Some(a), Some(b)) = (from.element(), to.element()) {
        return can_cast(a, b);
    }
    let num = |k: TypeKind| matches!(k, Int2 | Int4 | Int8 | Float4 | Float8 | Numeric);
    match (from, to) {
        (a, b) if num(a) && num(b) => true,
        (a, b) if a.is_string() || b.is_string() => true,
        (Json, Jsonb) | (Jsonb, Json) => true,
        (Int4, Bool) | (Bool, Int4) => true,
        (Int2 | Int4 | Int8, b) if b.is_oid() => true,
        (a, Int4 | Int8) if a.is_oid() => true,
        (a, b) if a.is_oid() && b.is_oid() => true,
        (a, b) if a.vector_element().is_some() && a.vector_element() == b.element() => true,
        (TypeKind::Cidr, TypeKind::Inet) => true,
        (TypeKind::Bit, TypeKind::Varbit) | (TypeKind::Varbit, TypeKind::Bit) => true,
        _ => Func::casting(from, to).is_some(),
    }
}

/// The result type of `func` on these argument types, or `42883`.
fn func_type(func: Func, args: &[SqlType]) -> Result<SqlType> {
    let kinds: Vec<TypeKind> = args.iter().map(|t| t.kind).collect();
    if func.takes(&kinds) {
        return Ok(func.ret());
    }
    let names: Vec<String> = args.iter().map(ToString::to_string).collect();
    Err(ExecError::new(
        SqlState::UndefinedFunction,
        format!(
            "function {}({}) does not exist",
            func.name(),
            names.join(", ")
        ),
    ))
}
