//! Expressions without a dedicated kernel, row by row over the selection
//! through the scalar evaluator's operations: casts, functions,
//! `IN`, `||`, `LIKE`, unary minus.

use std::borrow::Cow;

use super::Val;
use super::room::Room;
use crate::batch::{Batch, Column, Sel, Values};
use crate::error::Result;
use crate::expr::Expr;
use crate::scalar::eval::{Env, eval_row};
use crate::types::{Datum, SqlType};

/// Evaluates `e` on each selected row, of which there is one; other rows get null. What reads no
/// column and is the same each time is evaluated once.
pub(super) fn per_row<'b>(
    e: &Expr,
    ty: SqlType,
    batch: &'b Batch,
    sel: Sel<'_>,
    env: &Env<'_>,
) -> Result<Val<'b>> {
    let mut by_row = e.is_volatile();
    e.visit(&mut |x| by_row |= matches!(x, Expr::Column(_)));
    if !by_row && !sel.is_empty() {
        return Ok(Val::Const(eval_row(e, &[], env)?, ty));
    }
    let mut out = [Column::with_capacity(ty, batch.len)?];
    fill(&[e], &mut out, batch, sel, env)?;
    let [out] = out;
    Ok(Val::Col(Cow::Owned(out)))
}

/// Evaluates all of `exprs` on one selected row after the other.
pub(crate) fn rows(
    exprs: &[&Expr],
    batch: &Batch,
    sel: Sel<'_>,
    env: &Env<'_>,
) -> Result<Vec<Column>> {
    let schema = super::schema_of(batch);
    let mut out = exprs
        .iter()
        .map(|e| Column::with_capacity(e.ty(&schema)?, batch.len))
        .collect::<Result<Vec<_>>>()?;
    fill(exprs, &mut out, batch, sel, env)?;
    Ok(out)
}

fn fill(
    exprs: &[&Expr],
    out: &mut [Column],
    batch: &Batch,
    sel: Sel<'_>,
    env: &Env<'_>,
) -> Result<()> {
    // Only the columns the expressions read are turned into values.
    let mut used = vec![false; batch.columns.len()];
    for e in exprs {
        e.visit(&mut |x| {
            if let Expr::Column(i) = x {
                used[*i] = true;
            }
        });
    }
    let mut row: Vec<Datum> = vec![Datum::Null; batch.columns.len()];
    let mut rooms: Vec<Room<'_>> = out.iter().map(|_| Room::new(env.budget)).collect();
    let nulls = |out: &mut [Column]| out.iter_mut().try_for_each(|c| c.push(&Datum::Null));
    let mut next = 0usize;
    let mut res = Ok(());
    sel.for_each(|i| {
        if res.is_err() {
            return;
        }
        while next < i {
            res = nulls(out);
            next += 1;
        }
        for (k, c) in batch.columns.iter().enumerate() {
            if used[k] {
                row[k] = c.datum(i);
            }
        }
        for ((e, out), room) in exprs.iter().zip(out.iter_mut()).zip(&mut rooms) {
            res = eval_row(e, &row, env).and_then(|v| {
                if let (Values::Bytes { data, .. }, Some(b)) = (&out.values, v.bytes()) {
                    room.grow(data.len() + b.len())?;
                }
                out.push(&v)
            });
            if res.is_err() {
                return;
            }
        }
        next = i + 1;
    });
    res?;
    while next < batch.len {
        nulls(out)?;
        next += 1;
    }
    for (out, room) in out.iter_mut().zip(rooms) {
        out.charge = room.charge();
    }
    Ok(())
}
