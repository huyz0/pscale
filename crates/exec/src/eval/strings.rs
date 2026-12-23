//! Casts from one string type to another: `text`, `varchar`, `char(n)` and `name`.

use super::{Sel, Val, arg_kind, bpchar, eval, text};
use crate::batch::Batch;
use crate::error::Result;
use crate::expr::Expr;
use crate::scalar::eval::Env;
use crate::types::{SqlType, TypeKind};

/// The cast `e` of the string `arg` to the string type `to`, with the values and the nulls of its
/// result but not always the type. `None` if it is done a row at a time.
pub(super) fn cast<'b>(
    e: &Expr,
    arg: &Expr,
    to: SqlType,
    batch: &'b Batch,
    sel: Sel<'_>,
    env: &Env<'_>,
) -> Result<Option<Val<'b>>> {
    let from = arg_kind(arg, batch)?;
    let assign = matches!(e, Expr::AssignCast { .. });
    if from != TypeKind::Bpchar && keeps(from, to) {
        return Ok(Some(eval(arg, batch, sel, env)?));
    }
    let Val::Col(c) = eval(arg, batch, sel, env)? else {
        return Ok(None);
    };
    match (from, to.kind) {
        (_, TypeKind::Bpchar) => bpchar::to_bpchar(&c, to, assign, batch.len, sel, env.budget),
        (TypeKind::Bpchar, _) => bpchar::from_bpchar(&c, to, batch.len),
        _ => text::to_varchar(&c, to, assign, batch.len, sel),
    }
}

/// Whether a value of `from`, not a `char(n)`, is the same bytes as a `to`.
fn keeps(from: TypeKind, to: SqlType) -> bool {
    match to.kind {
        TypeKind::Text => true,
        TypeKind::Varchar => !to.has_length(),
        TypeKind::Name => from == TypeKind::Name,
        _ => false,
    }
}

/// An operand of a comparison or a pattern: without the cast of a `varchar` or a `name` to `text`,
/// which changes no byte, so no value is copied for it.
pub(super) fn as_stored<'e>(e: &'e Expr, batch: &Batch) -> Result<&'e Expr> {
    match e {
        Expr::Cast { arg, to }
            if to.kind == TypeKind::Text
                && matches!(
                    arg_kind(arg, batch)?,
                    TypeKind::Text | TypeKind::Varchar | TypeKind::Name
                ) =>
        {
            Ok(arg)
        }
        _ => Ok(e),
    }
}
