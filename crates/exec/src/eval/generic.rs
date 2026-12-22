//! Expressions without a dedicated kernel, row by row over the selection
//! through the scalar evaluator's operations: casts, functions, `CASE`,
//! `IN`, `COALESCE`, `NULLIF`, `||`, `LIKE`, unary minus.

use std::borrow::Cow;

use super::Val;
use super::room::Room;
use crate::batch::{Batch, Column, Sel, Values};
use crate::error::Result;
use crate::expr::Expr;
use crate::scalar::eval::{Env, eval_row};
use crate::types::{Datum, SqlType};

/// Evaluates `e` on each selected row; other rows get null.
pub(super) fn per_row<'b>(
    e: &Expr,
    ty: SqlType,
    batch: &'b Batch,
    sel: Sel<'_>,
    env: &Env<'_>,
) -> Result<Val<'b>> {
    let mut out = Column::with_capacity(ty, batch.len)?;
    // Only the columns the expression reads are turned into values.
    let mut used = vec![false; batch.columns.len()];
    e.visit(&mut |x| {
        if let Expr::Column(i) = x {
            used[*i] = true;
        }
    });
    let mut row: Vec<Datum> = vec![Datum::Null; batch.columns.len()];
    let mut room = Room::new(env.budget);
    let mut next = 0usize;
    let mut res = Ok(());
    sel.for_each(|i| {
        if res.is_err() {
            return;
        }
        while next < i {
            res = out.push(&Datum::Null);
            next += 1;
        }
        for (k, c) in batch.columns.iter().enumerate() {
            if used[k] {
                row[k] = c.datum(i);
            }
        }
        res = eval_row(e, &row, env).and_then(|v| {
            if let (Values::Bytes { data, .. }, Some(b)) = (&out.values, v.bytes()) {
                room.grow(data.len() + b.len())?;
            }
            out.push(&v)
        });
        next = i + 1;
    });
    res?;
    while next < batch.len {
        out.push(&Datum::Null)?;
        next += 1;
    }
    out.charge = room.charge();
    Ok(Val::Col(Cow::Owned(out)))
}
