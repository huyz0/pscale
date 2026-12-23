//! Lowering operations on arrays.

use pscale_exec::arrays::{ArrayFunc, ArrayOp, Test};
use pscale_exec::expr::Expr as X;
use pscale_exec::types::{SqlType as XType, TypeKind};

use super::lower::{Lowerer, common_kind, ty, widen};
use super::operator::{binary_op, function_of, op_row, unsupported_op};
use crate::error::{SqlError, SqlResult};
use crate::ir::{ArrayForm, Expr};
use crate::types::{Oid, SqlType};

impl Lowerer<'_> {
    pub(super) fn array_call(&self, f: ArrayFunc, args: &[Expr], result: SqlType) -> SqlResult<X> {
        Ok(X::Array {
            op: ArrayOp::Call(f),
            args: self.list(args)?,
            ty: ty(result)?,
        })
    }

    pub(super) fn array(&self, form: &ArrayForm, args: &[Expr], t: SqlType) -> SqlResult<X> {
        let op = match form {
            ArrayForm::Build { nested } => ArrayOp::Build { nested: *nested },
            ArrayForm::Element => ArrayOp::Element,
            ArrayForm::Slice(bounds) => ArrayOp::Slice(bounds.as_slice().into()),
            ArrayForm::Set(bounds) => ArrayOp::Set(bounds.as_deref().map(Into::into)),
            ArrayForm::SetJson { numbered } => ArrayOp::SetJson {
                numbered: *numbered,
            },
            ArrayForm::Variadic(oid) => {
                let f = ArrayFunc::variadic(*oid);
                ArrayOp::Call(f.ok_or_else(|| SqlError::unsupported("VARIADIC"))?)
            }
            ArrayForm::Any { op, all } => return self.any(*op, *all, args),
        };
        Ok(X::Array {
            op,
            args: self.list(args)?,
            ty: ty(t)?,
        })
    }

    /// `x op ANY (a)`: the value and the elements as the kind `op` compares in.
    fn any(&self, oid: Oid, all: bool, args: &[Expr]) -> SqlResult<X> {
        let [value, array] = args else {
            return Err(SqlError::internal("ANY takes a value and an array"));
        };
        let row = op_row(oid)?;
        let (mut x, mut a) = (self.expr(value)?, self.expr(array)?);
        let test = match binary_op(row.name) {
            Some(op) if op.is_comparison() => {
                let common = common_kind(row, value)?;
                x = widen(x, value.ty(), common)?;
                let kind = common
                    .array()
                    .ok_or_else(|| unsupported_op(row.name, &[row.left, row.right]))?;
                if ty(array.ty())?.kind != kind {
                    a = a.cast(XType::of(kind));
                }
                Test::Op(op)
            }
            Some(op) if op.is_pattern() && ty(value.ty())?.kind != TypeKind::Bytea => Test::Op(op),
            _ => {
                let func = function_of(row);
                Test::Func(func.ok_or_else(|| unsupported_op(row.name, &[row.left, row.right]))?)
            }
        };
        Ok(X::Array {
            op: ArrayOp::Any { test, all },
            args: vec![x, a],
            ty: XType::of(TypeKind::Bool),
        })
    }
}
