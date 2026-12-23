//! What `INSERT` and `UPDATE` assign to: a column, or elements of its array
//! (`transformAssignedExpr`).

use pg_query::protobuf::Node;
use pg_query::protobuf::node::Node as N;

use super::{Binder, inner};
use crate::catalog::TableDef;
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{ArrayForm, Expr};
use crate::resolve::Ctx;
use crate::types::{JSONB, SqlType, type_name};

/// A column, or a part of it.
#[derive(Clone, Copy)]
pub(super) struct Target<'n> {
    /// Which column of the table.
    pub(super) col: usize,
    /// Where it is named.
    pub(super) at: i32,
    /// The subscripts behind its name.
    pub(super) part: &'n [Node],
}

impl Binder<'_> {
    /// The value of the target's column once `e`, at `loc`, is assigned to it; `base` is the
    /// column's before, and `base_at` where that is read, if it is.
    pub(super) fn assign_to(
        &mut self,
        table: &TableDef,
        to: Target<'_>,
        (base, base_at): (Expr, i32),
        e: Expr,
        loc: i32,
    ) -> SqlResult<Expr> {
        let (ty, name) = (table.columns[to.col].ty, &*table.columns[to.col].name);
        if to.part.is_empty() {
            return self.assign(e, ty, name, loc);
        }
        let end = to
            .part
            .iter()
            .position(|n| !matches!(inner(n), Some(N::AIndices(_))));
        let (subscripts, field) = to.part.split_at(end.unwrap_or(to.part.len()));
        let subscripts: Vec<_> = subscripts
            .iter()
            .filter_map(|n| match inner(n) {
                Some(N::AIndices(i)) => Some(&**i),
                _ => None,
            })
            .collect();
        let (mut args, mut form, mut of) = (vec![base], None, ty);
        if !subscripts.is_empty() {
            form = Some(if ty.oid == JSONB {
                let (path, numbered) = self.json_path(&subscripts)?;
                args.push(path);
                ArrayForm::SetJson { numbered }
            } else {
                let element = self.element_of(ty, base_at)?;
                let bounds = self.subscripts(&subscripts, &mut args)?;
                let oid = if bounds.is_some() { ty.oid } else { element };
                of = SqlType { oid, ..ty };
                ArrayForm::Set(bounds)
            });
        }
        let (Some(form), []) = (form, field) else {
            let Some(N::String(field)) = field.first().and_then(inner) else {
                return Err(self.err_at(
                    SqlState::FEATURE_NOT_SUPPORTED,
                    "row expansion via \"*\" is not supported here",
                    to.at,
                ));
            };
            return Err(self.err_at(
                SqlState::DATATYPE_MISMATCH,
                format!(
                    "cannot assign to field \"{}\" of column \"{name}\" because its type {} is \
                     not a composite type",
                    field.sval,
                    type_name(of.oid)
                ),
                to.at,
            ));
        };
        let from = e.ty().oid;
        let value = self.coerce(e, of, Ctx::Assignment, loc)?;
        args.push(value.ok_or_else(|| {
            let message = format!(
                "subscripted assignment to \"{name}\" requires type {} but expression is of type {}",
                type_name(of.oid),
                type_name(from)
            );
            self.err_at(SqlState::DATATYPE_MISMATCH, message, to.at)
                .with_hint("You will need to rewrite or cast the expression.")
        })?);
        Ok(Expr::Array { form, args, ty })
    }

    /// Refuses `DEFAULT` for a part of a column.
    pub(super) fn default_of_part(&self, to: Target<'_>) -> SqlResult<()> {
        let message = match to.part.first().map(inner) {
            None => return Ok(()),
            Some(Some(N::AIndices(_))) => "cannot set an array element to DEFAULT",
            Some(_) => "cannot set a subfield to DEFAULT",
        };
        Err(self.err_at(SqlState::FEATURE_NOT_SUPPORTED, message, to.at))
    }
}

/// Puts what `prior` assigns to a column under what `next` does, both to parts of it: they
/// happen from left to right (`process_matched_tle`).
pub(super) fn after(prior: Expr, mut next: Expr, column: &str) -> SqlResult<Expr> {
    let sets = |e: &Expr| {
        matches!(
            e,
            Expr::Array {
                form: ArrayForm::Set(_) | ArrayForm::SetJson { .. },
                ..
            }
        )
    };
    let both = sets(&prior) && sets(&next);
    match &mut next {
        Expr::Array { args, .. } if both => {
            args[0] = prior;
            Ok(next)
        }
        // Raised without a position, as the rewriter does.
        _ => Err(SqlError::new(
            SqlState::SYNTAX_ERROR,
            format!("multiple assignments to same column \"{column}\""),
        )),
    }
}
