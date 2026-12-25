//! `coerce_type` and `coerce_type_typmod`: turning an expression into another type the way
//! Postgres's parser does, with the same failures.

use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{CastKind, Expr, Form, Value};
use crate::pgcat::pg;
use crate::resolve::{Ctx, Path, coercion_path};
use crate::types::{
    BIT, BOOL, FLOAT4, FLOAT8, INT4, INT8, NUMERIC, SqlType, UNKNOWN, VECTOR, element_type,
    type_name,
};

use super::Binder;

impl Binder<'_> {
    /// `coerce_to_target_type`: `None` when no coercion exists in `ctx`.
    pub(crate) fn coerce(
        &mut self,
        e: Expr,
        target: SqlType,
        ctx: Ctx,
        location: i32,
    ) -> SqlResult<Option<Expr>> {
        let source = e.ty();
        let explicit = ctx == Ctx::Explicit;
        let form = form_of(explicit);
        let base = SqlType::new(target.oid);
        let converted = if source.oid == target.oid {
            e
        } else if source.oid == UNKNOWN {
            match e {
                Expr::Param { n, .. } => Expr::Param {
                    n,
                    ty: self.set_param(n, base, location)?,
                },
                other => Expr::Cast {
                    arg: Box::new(other),
                    ty: base,
                    kind: CastKind::Io,
                    form,
                },
            }
        } else if let Expr::Const {
            value: value @ Value::Numeric(_),
            ty,
            slot,
        } = &e
            && (ty.oid, ty.typmod) == (NUMERIC, -1)
            && matches!(target.oid, FLOAT4 | FLOAT8)
        {
            // The digits are read as the float: a `numeric` between need not hold them.
            let read = Expr::Const {
                value: value.clone(),
                ty: base,
                slot: *slot,
            };
            match explicit {
                true => Expr::Cast {
                    arg: Box::new(read),
                    ty: base,
                    kind: CastKind::Relabel,
                    form,
                },
                false => read,
            }
        } else {
            let Some(path) = coercion_path(source.oid, target.oid, ctx) else {
                return Ok(None);
            };
            let kind = match path {
                Path::Relabel => CastKind::Relabel,
                Path::Func(f) => CastKind::Func(f),
                Path::Io => CastKind::Io,
            };
            // A number is made a `bit` of a length, not of one and then of another; so an array a
            // `vector`.
            let ty = match (kind, element_type(source.oid)) {
                (CastKind::Func(_), _) if matches!(target.oid, BIT | VECTOR) => target,
                (_, Some(INT4 | INT8)) if element_type(target.oid) == Some(BIT) => target,
                _ => base,
            };
            Expr::Cast {
                arg: Box::new(e),
                ty,
                kind,
                form,
            }
        };
        let made = source.oid != target.oid;
        let out = self.coerce_typmod(converted, target, explicit, made);
        if source.oid == UNKNOWN {
            self.note_literal(&out);
        }
        Ok(Some(out))
    }

    /// `coerce_type_typmod`: applies the target's modifier through its length coercion
    /// function, when it has one and the value's modifier differs. `made` says that the same cast
    /// made `e`, whose conversion is then not shown beside it (`hide_coercion_node`).
    fn coerce_typmod(&self, e: Expr, target: SqlType, explicit: bool, made: bool) -> Expr {
        let ty = e.ty();
        if explicit && target.typmod < 0 && ty.typmod >= 0 && !made {
            // `applyRelabelType`: the modifier is gone, and nothing else changes.
            return Expr::Cast {
                arg: Box::new(e),
                ty: target,
                kind: CastKind::Relabel,
                form: Form::Explicit,
            };
        }
        if target.typmod < 0 || ty.typmod == target.typmod {
            return e;
        }
        let coerced = element_type(target.oid).unwrap_or(target.oid);
        let has_length_coercion = pg()
            .casts
            .get(&(coerced, coerced))
            .is_some_and(|c| c.func != 0);
        if !has_length_coercion {
            return e;
        }
        Expr::Cast {
            arg: Box::new(if made { e.written(Form::Plain) } else { e }),
            ty: target,
            kind: CastKind::Typmod { explicit },
            form: form_of(explicit),
        }
    }

    /// `coerce_to_target_type` or Postgres's assignment error, for a value stored into a
    /// column.
    pub(crate) fn assign(
        &mut self,
        e: Expr,
        target: SqlType,
        column: &str,
        location: i32,
    ) -> SqlResult<Expr> {
        let source = e.ty();
        self.coerce(e, target, Ctx::Assignment, location)?
            .ok_or_else(|| {
                self.err_at(
                    SqlState::DATATYPE_MISMATCH,
                    format!(
                        "column \"{column}\" is of type {} but expression is of type {}",
                        type_name(target.oid),
                        type_name(source.oid)
                    ),
                    location,
                )
                .with_hint("You will need to rewrite or cast the expression.")
            })
    }

    /// `coerce_to_boolean`: `argument of WHERE must be type boolean, not type integer`.
    pub(crate) fn coerce_boolean(&mut self, e: Expr, what: &str, location: i32) -> SqlResult<Expr> {
        let ty = e.ty();
        let coerced = if ty.oid == BOOL {
            Some(e)
        } else {
            self.coerce(e, SqlType::new(BOOL), Ctx::Assignment, location)?
        };
        match coerced {
            Some(c) => self.no_set(&c, what, location).map(|()| c),
            None => Err(self.err_at(
                SqlState::DATATYPE_MISMATCH,
                format!(
                    "argument of {what} must be type boolean, not type {}",
                    type_name(ty.oid)
                ),
                location,
            )),
        }
    }

    /// Refuses a condition that gives rows, as an argument of `what`.
    pub(super) fn no_set(&self, e: &Expr, what: &str, location: i32) -> SqlResult<()> {
        if self.set_calls.is_empty() || !e.gives_rows() {
            return Ok(());
        }
        Err(self.err_at(
            SqlState::DATATYPE_MISMATCH,
            format!("argument of {what} must not return a set"),
            location,
        ))
    }

    /// `coerce_to_specific_type` for `LIMIT` and `OFFSET`: `bigint`.
    pub(crate) fn coerce_to(
        &mut self,
        e: Expr,
        target: SqlType,
        what: &str,
        location: i32,
    ) -> SqlResult<Expr> {
        let ty = e.ty();
        if ty.oid == target.oid {
            return Ok(e);
        }
        self.coerce(e, target, Ctx::Assignment, location)?
            .ok_or_else(|| {
                self.err_at(
                    SqlState::DATATYPE_MISMATCH,
                    format!(
                        "argument of {what} must be type {}, not type {}",
                        type_name(target.oid),
                        type_name(ty.oid)
                    ),
                    location,
                )
            })
    }

    /// An implicit coercion that must exist (operator and function arguments after
    /// resolution chose types it can reach).
    pub(crate) fn coerce_implicit(
        &mut self,
        e: Expr,
        target: SqlType,
        location: i32,
    ) -> SqlResult<Expr> {
        let source = e.ty();
        self.coerce(e, target, Ctx::Implicit, location)?
            .ok_or_else(|| {
                SqlError::new(
                    SqlState::CANNOT_COERCE,
                    format!(
                        "cannot cast type {} to {}",
                        type_name(source.oid),
                        type_name(target.oid)
                    ),
                )
            })
    }
}

fn form_of(explicit: bool) -> Form {
    match explicit {
        true => Form::Explicit,
        false => Form::Plain,
    }
}
