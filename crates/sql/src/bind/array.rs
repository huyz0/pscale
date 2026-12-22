//! `ARRAY[..]`, subscripts and slices, and `ANY` and `ALL` over arrays.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{AArrayExpr, AExpr, AIndices, AIndirection, Node};

use super::{Binder, inner, location};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{ArrayForm, Bounds, Expr, Value};
use crate::resolve::{self, Ctx};
use crate::types::{
    self, BOOL, INT4, SqlType, UNKNOWN, element_type, is_polymorphic, is_supported, type_name,
};

/// `MAXDIM`.
const MAX_DIMS: usize = 6;

impl Binder<'_> {
    /// `transformArrayExpr`; `target` is the array type a cast gives it.
    pub(super) fn array_expr(
        &mut self,
        a: &AArrayExpr,
        target: Option<SqlType>,
    ) -> SqlResult<Expr> {
        self.depth += 1;
        let r = match self.depth > super::MAX_DEPTH {
            true => Err(SqlError::stack_depth()),
            false => self.array_expr_inner(a, target),
        };
        self.depth -= 1;
        r
    }

    fn array_expr_inner(&mut self, a: &AArrayExpr, target: Option<SqlType>) -> SqlResult<Expr> {
        let mut args = Vec::with_capacity(a.elements.len());
        let mut nested = false;
        for e in &a.elements {
            let bound = match inner(e) {
                // An `ARRAY` inside is of the whole one's type.
                Some(N::AArrayExpr(a)) => self.array_expr(a, target)?,
                _ => self.expr(e)?,
            };
            nested |= element_type(bound.ty().oid).is_some();
            args.push(bound);
        }
        let locs: Vec<i32> = a.elements.iter().map(location).collect();
        let (oid, args) = match target {
            Some(array) => {
                let element = element_type(array.oid).unwrap_or(array.oid);
                let to = SqlType {
                    oid: if nested { array.oid } else { element },
                    ..array
                };
                let mut out = Vec::with_capacity(args.len());
                for (e, &loc) in args.into_iter().zip(&locs) {
                    let from = e.ty().oid;
                    let e = self.coerce(e, to, Ctx::Explicit, loc)?;
                    out.push(e.ok_or_else(|| {
                        self.err_at(
                            SqlState::CANNOT_COERCE,
                            format!(
                                "cannot cast type {} to {}",
                                type_name(from),
                                type_name(to.oid)
                            ),
                            loc,
                        )
                    })?);
                }
                (array.oid, out)
            }
            None if args.is_empty() => {
                return Err(self
                    .err_at(
                        SqlState::INDETERMINATE_DATATYPE,
                        "cannot determine type of empty array",
                        a.location,
                    )
                    .with_hint(
                        "Explicitly cast to the desired type, for example ARRAY[]::integer[].",
                    ));
            }
            None => {
                let ty = self.common_type(&args, &locs, "ARRAY")?;
                let args = self.coerce_all(args, ty, &locs, "ARRAY")?;
                let missing = |mut e: SqlError| {
                    e.position = crate::error::char_position(self.sql, a.location);
                    e
                };
                let oid = match nested {
                    true => ty.oid,
                    false => types::array_type_or_error(ty.oid).map_err(missing)?,
                };
                (oid, args)
            }
        };
        // exprTypmod: a modifier that all elements share.
        let first = args.first().map_or(-1, |e| e.ty().typmod);
        let shared = args.iter().all(|e| e.ty().typmod == first);
        Ok(Expr::Array {
            form: ArrayForm::Build { nested },
            args,
            ty: SqlType::with_typmod(oid, if shared { first } else { -1 }),
        })
    }

    /// `transformIndirection`, of subscripts alone: no type here has fields.
    pub(super) fn indirection(&mut self, a: &AIndirection) -> SqlResult<Expr> {
        let empty = Node::default();
        let base = a.arg.as_deref().unwrap_or(&empty);
        let value = self.expr(base)?;
        let mut subscripts = Vec::with_capacity(a.indirection.len());
        for i in &a.indirection {
            if let Some(N::AIndices(i)) = inner(i) {
                subscripts.push(&**i);
                continue;
            }
            let ty = match subscripts.is_empty() {
                true => value.ty(),
                false => self.subscripted(value, &subscripts, location(base))?.ty(),
            };
            let ty = type_name(ty.oid);
            return Err(match inner(i) {
                Some(N::String(field)) => self.err_at(
                    SqlState::WRONG_OBJECT_TYPE,
                    format!(
                        "column notation .{} applied to type {ty}, which is not a composite type",
                        field.sval
                    ),
                    location(base),
                ),
                _ => SqlError::new(
                    SqlState::WRONG_OBJECT_TYPE,
                    format!("type {ty} is not composite"),
                ),
            });
        }
        self.subscripted(value, &subscripts, location(base))
    }

    /// `transformContainerSubscripts` of an array.
    fn subscripted(&mut self, value: Expr, of: &[&AIndices], loc: i32) -> SqlResult<Expr> {
        let array = value.ty();
        let Some(element) = element_type(array.oid) else {
            return Err(self.err_at(
                SqlState::DATATYPE_MISMATCH,
                format!(
                    "cannot subscript type {} because it does not support subscripting",
                    type_name(array.oid)
                ),
                loc,
            ));
        };
        let is_slice = of.iter().any(|i| i.is_slice);
        let mut args = vec![value];
        let mut bounds = Vec::with_capacity(of.len());
        for i in of {
            // Beside a slice, a lone subscript is an upper bound from 1.
            let one = is_slice && !i.is_slice;
            bounds.push(Bounds {
                lower: one || i.lidx.is_some(),
                upper: i.uidx.is_some(),
            });
            if one {
                args.push(Expr::Const {
                    value: Value::Int(1),
                    ty: SqlType::new(INT4),
                    slot: None,
                });
            }
            for n in [&i.lidx, &i.uidx].into_iter().flatten() {
                let e = self.expr(n)?;
                let e = self.coerce(e, SqlType::new(INT4), Ctx::Assignment, location(n))?;
                args.push(e.ok_or_else(|| {
                    // Postgres asks for the place of the coercion that failed: it has none.
                    SqlError::new(
                        SqlState::DATATYPE_MISMATCH,
                        "array subscript must have type integer",
                    )
                })?);
            }
        }
        if of.len() > MAX_DIMS {
            return Err(SqlError::new(
                SqlState::PROGRAM_LIMIT_EXCEEDED,
                format!(
                    "number of array dimensions ({}) exceeds the maximum allowed ({MAX_DIMS})",
                    of.len()
                ),
            ));
        }
        let (form, oid) = match is_slice {
            true => (ArrayForm::Slice(bounds), array.oid),
            false => (ArrayForm::Element, element),
        };
        Ok(Expr::Array {
            form,
            args,
            ty: SqlType { oid, ..array },
        })
    }

    /// `make_scalar_array_op` of `x op ANY (a)` and `x op ALL (a)`.
    pub(super) fn any_all(&mut self, a: &AExpr, name: &str, all: bool) -> SqlResult<Expr> {
        let empty = Node::default();
        let left = self.expr(a.lexpr.as_deref().unwrap_or(&empty))?;
        let right = self.expr(a.rexpr.as_deref().unwrap_or(&empty))?;
        let (lt, at) = (left.ty().oid, right.ty().oid);
        let wrong = |b: &Self, what: &str| {
            let message = format!("op ANY/ALL (array) requires {what}");
            b.err_at(SqlState::WRONG_OBJECT_TYPE, message, a.location)
        };
        let rt = match at {
            UNKNOWN => UNKNOWN,
            _ => element_type(at).ok_or_else(|| wrong(self, "array on right side"))?,
        };
        let op = resolve::oper(name, Some(lt), rt).map_err(|mut e| {
            e.position = crate::error::char_position(self.sql, a.location);
            e
        })?;
        if op.result != BOOL {
            return Err(wrong(self, "operator to yield boolean"));
        }
        // The element would be an array itself, which no array has.
        if is_polymorphic(op.right) {
            types::array_type_or_error(lt).map_err(|mut e| {
                e.position = crate::error::char_position(self.sql, a.location);
                e
            })?;
        }
        let array = types::array_type(op.right)
            .filter(|t| is_supported(*t))
            .ok_or_else(|| SqlError::unsupported(&format!("operator {name} ANY and ALL")))?;
        let args = vec![
            self.coerce_implicit(left, SqlType::new(op.left), a.location)?,
            self.coerce_implicit(right, SqlType::new(array), a.location)?,
        ];
        Ok(Expr::Array {
            form: ArrayForm::Any { op: op.oid, all },
            args,
            ty: SqlType::new(BOOL),
        })
    }
}
