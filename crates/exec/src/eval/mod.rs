//! Vectorized expression evaluation over a batch.
//!
//! An expression evaluates over a selection of a batch's physical rows and
//! yields a column of the batch's physical length: values at rows outside
//! the selection are unspecified. Errors are raised only for selected rows
//! with valid inputs, so a row a filter removed, or that an earlier `AND`
//! arm made false, never raises (AC-63). Fixed-width kernels run dense over
//! every physical row, which the compiler vectorizes, and check errors only
//! where they count.

mod access;
mod arith;
mod bpchar;
mod choose;
mod cmp;
mod generic;
mod io;
mod like;
mod logic;
mod number;
pub(crate) mod room;
mod select;
pub(crate) mod strings;
mod text;

use std::borrow::Cow;

pub(crate) use self::generic::rows as per_row;
use self::room::{Held, Room, operand, operands};
use crate::batch::{Batch, Bitmap, Column, Sel, Values, offset};
use crate::error::Result;
use crate::expr::{BinaryOp, Expr, UnaryOp};
use crate::func::{Func, concat::concat};
use crate::memory::MemoryBudget;
use crate::scalar::eval::{Env, param};
use crate::scalar::ops;
use crate::types::{Datum, SqlType, TypeKind};

/// An evaluated operand: a column (borrowed from the batch or computed) or
/// one value for every row.
#[derive(Debug)]
pub enum Val<'b> {
    /// One value per physical row.
    Col(Cow<'b, Column>),
    /// The same value on every row.
    Const(Datum, SqlType),
}

impl Val<'_> {
    /// The value's type.
    pub fn ty(&self) -> SqlType {
        match self {
            Val::Col(c) => c.ty,
            Val::Const(_, ty) => *ty,
        }
    }

    /// The value as a column of `n` rows, of which `sel` are read.
    pub fn into_column(self, n: usize, sel: Sel<'_>, env: &Env<'_>) -> Result<Column> {
        match self {
            Val::Col(c) => Ok(c.into_owned()),
            Val::Const(d, ty) => broadcast(&d, ty, n, sel, env.budget),
        }
    }
}

/// A column of `n` rows with `d` in each row of `sel`, counted against
/// `budget` if it is large.
pub fn broadcast(
    d: &Datum,
    ty: SqlType,
    n: usize,
    sel: Sel<'_>,
    budget: Option<&MemoryBudget>,
) -> Result<Column> {
    if let Some(b) = d.bytes() {
        let total = b.len().saturating_mul(sel.len());
        let mut room = Room::new(budget);
        room.fit(total)?;
        let mut offsets = vec![0u32; n + 1];
        offset(total)?;
        sel.for_each(|i| offsets[i + 1] = b.len() as u32);
        add_up(&mut offsets);
        let mut c = Column::with_capacity(ty, 0)?;
        c.values = Values::Bytes {
            offsets,
            data: b.repeat(sel.len()),
        };
        c.charge = room.charge();
        return Ok(c);
    }
    let mut c = Column::with_capacity(ty, n)?;
    match (&mut c.values, d) {
        (Values::Bool(v), Datum::Bool(b)) => v.resize(n, u8::from(*b)),
        (Values::I16(v), Datum::Int2(x)) => v.resize(n, *x),
        (Values::I32(v), Datum::Int4(x) | Datum::Date(x)) => v.resize(n, *x),
        (
            Values::I64(v),
            Datum::Int8(x) | Datum::Time(x) | Datum::Timestamp(x) | Datum::TimestampTz(x),
        ) => v.resize(n, *x),
        (Values::I64(v), Datum::Oid(x)) => v.resize(n, i64::from(*x)),
        (Values::F32(v), Datum::Float4(x)) => v.resize(n, *x),
        (Values::F64(v), Datum::Float8(x)) => v.resize(n, *x),
        (Values::U128(v), Datum::Uuid(x)) => v.resize(n, u128::from_be_bytes(*x)),
        (Values::U128(v), Datum::TimeTz(x)) => v.resize(n, x.key()),
        (Values::Interval(v), Datum::Interval(x)) => v.resize(n, *x),
        _ => {
            for _ in 0..n {
                c.push(d)?;
            }
        }
    }
    Ok(c)
}

/// Turns lengths of byte values, each behind its row's start, into the
/// offsets they add up to; the sum fits one.
fn add_up(offsets: &mut [u32]) {
    let mut end = 0;
    for o in offsets {
        end += *o;
        *o = end;
    }
}

/// Evaluates `e` over the rows `sel` of `batch`.
pub fn eval<'b>(e: &Expr, batch: &'b Batch, sel: Sel<'_>, env: &Env<'_>) -> Result<Val<'b>> {
    let ty = || {
        let plain = e.plain_ty(&|i| batch.columns[i].ty);
        debug_assert!(plain.is_none_or(|t| e.ty(&schema_of(batch)).is_ok_and(|ty| ty == t)));
        plain.map_or_else(|| e.ty(&schema_of(batch)), Ok)
    };
    Ok(match e {
        Expr::Column(i) => Val::Col(Cow::Borrowed(&batch.columns[*i])),
        // No row reads it: a constant is not computed, so it raises nothing, as row at a time.
        _ if sel.is_empty() => Val::Const(Datum::Null, ty()?),
        Expr::Literal { value, ty } => Val::Const(value.clone(), *ty),
        Expr::Param { index, ty } => Val::Const(param(env, *index)?.clone(), *ty),
        Expr::InitRef { index, ty } => Val::Const(env.init.get(*index)?, *ty),
        Expr::Subplan { index, args, ty } => {
            let mut held = Held::new(env.budget);
            let mut vals = Vec::with_capacity(args.len());
            for (a, _) in args {
                vals.push(operand(a, batch, sel, env, &mut held)?);
            }
            let from = env.init.lazy(*index)?;
            from.subplan(*index, &vals, *ty, (batch.len, sel))?
        }
        Expr::Binary { op, left, right } if op.is_comparison() && !is_distinct_op(*op) => {
            let l = eval(strings::as_stored(left, batch)?, batch, sel, env)?;
            let r = eval(strings::as_stored(right, batch)?, batch, sel, env)?;
            cmp::compare(*op, l, r, batch.len, sel)?
        }
        Expr::Binary { op, left, right } if op.is_arithmetic() => {
            let l = eval(left, batch, sel, env)?;
            let r = eval(right, batch, sel, env)?;
            arith::arith(*op, l, r, batch.len, sel)?
        }
        Expr::Binary {
            op: BinaryOp::Concat,
            left,
            right,
        } => {
            let mut held = Held::new(env.budget);
            let mut side = |e| operand(e, batch, sel, env, &mut held);
            concat(&[side(left)?, side(right)?], batch.len, sel, env.budget)?
        }
        Expr::Binary { op, left, right } if op.is_pattern() => {
            let l = eval(strings::as_stored(left, batch)?, batch, sel, env)?;
            let r = eval(strings::as_stored(right, batch)?, batch, sel, env)?;
            let ci = matches!(op, BinaryOp::ILike | BinaryOp::NotILike);
            let negate = matches!(op, BinaryOp::NotLike | BinaryOp::NotILike);
            match (l, r) {
                (_, Val::Const(Datum::Null, _)) | (Val::Const(Datum::Null, _), _) => {
                    Val::Const(Datum::Null, SqlType::BOOL)
                }
                (Val::Col(c), Val::Const(Datum::Text(p), _)) => {
                    like::like(&c, p.as_bytes(), ci, negate, batch.len, sel)?
                }
                _ => generic::per_row(e, SqlType::BOOL, batch, sel, env)?,
            }
        }
        Expr::Cast { arg, to } | Expr::AssignCast { arg, to }
            if arith::widens(arg_kind(arg, batch)?, to.kind) =>
        {
            match eval(arg, batch, sel, env)? {
                Val::Col(c) => match arith::widen(&c, *to, batch.len) {
                    Some(v) => v,
                    None => generic::per_row(e, *to, batch, sel, env)?,
                },
                Val::Const(..) => generic::per_row(e, *to, batch, sel, env)?,
            }
        }
        Expr::Cast { arg, to } | Expr::AssignCast { arg, to }
            if number::casts(arg_kind(arg, batch)?, to.kind) =>
        {
            match eval(arg, batch, sel, env)? {
                Val::Col(c) => match number::cast(&c, *to, sel)? {
                    Some(v) => v,
                    None => generic::per_row(e, *to, batch, sel, env)?,
                },
                Val::Const(..) => generic::per_row(e, *to, batch, sel, env)?,
            }
        }
        Expr::Cast { arg, to } | Expr::AssignCast { arg, to }
            if to.kind.is_string() && arg_kind(arg, batch)?.is_string() =>
        {
            match strings::cast(e, arg, *to, batch, sel, env)? {
                Some(v) => typed(v, *to),
                None => generic::per_row(e, ty()?, batch, sel, env)?,
            }
        }
        Expr::Cast { arg, to } | Expr::AssignCast { arg, to }
            if io::is_json_cast(arg_kind(arg, batch)?, to.kind) =>
        {
            match eval(arg, batch, sel, env)? {
                Val::Col(c) => {
                    let cast = match to.kind {
                        TypeKind::Jsonb => io::from_text(&c, *to, batch.len, sel, env)?,
                        _ => io::to_text(&c, *to, batch.len, sel, env)?,
                    };
                    match cast {
                        Some(v) => v,
                        None => generic::per_row(e, *to, batch, sel, env)?,
                    }
                }
                Val::Const(..) => generic::per_row(e, *to, batch, sel, env)?,
            }
        }
        Expr::Cast { arg, to }
            if to.typmod < 0
                && let TypeKind::Jsonb = arg_kind(arg, batch)?
                && let Some(f) = Func::casting(TypeKind::Jsonb, to.kind) =>
        {
            let v = eval(arg, batch, sel, env)?;
            f.kernel(&[v], batch.len, sel, env)?
        }
        Expr::Cast { arg, to } | Expr::AssignCast { arg, to }
            if Func::lengthening(to.kind).is_some() =>
        {
            let v = eval(arg, batch, sel, env)?;
            match io::to_bits(v, arg_kind(arg, batch)?, e, *to, batch.len, sel, env)? {
                Some(v) => typed(v, *to),
                None => generic::per_row(e, *to, batch, sel, env)?,
            }
        }
        Expr::Cast { arg, to } if io::relates(arg_kind(arg, batch)?, to.kind) => {
            let v = eval(arg, batch, sel, env)?;
            io::related(v, arg_kind(arg, batch)?, *to, batch.len, sel, env)?
        }
        Expr::Cast { arg, to } if io::reads_in(to.kind) && arg_kind(arg, batch)?.is_string() => {
            match eval(arg, batch, sel, env)? {
                Val::Col(c) => match io::from_text(&c, *to, batch.len, sel, env)? {
                    Some(v) => v,
                    None => generic::per_row(e, ty()?, batch, sel, env)?,
                },
                Val::Const(..) => generic::per_row(e, ty()?, batch, sel, env)?,
            }
        }
        Expr::Cast { arg, to } if *to == SqlType::TEXT && io::reads(arg_kind(arg, batch)?) => {
            match eval(arg, batch, sel, env)? {
                Val::Col(c) => match io::to_text(&c, *to, batch.len, sel, env)? {
                    Some(v) => v,
                    None => generic::per_row(e, ty()?, batch, sel, env)?,
                },
                Val::Const(..) => generic::per_row(e, ty()?, batch, sel, env)?,
            }
        }
        Expr::Cast { arg, to } | Expr::AssignCast { arg, to }
            if relabels(arg_kind(arg, batch)?, to.kind) =>
        {
            match eval(arg, batch, sel, env)? {
                Val::Col(c) => typed(Val::Col(c), *to),
                Val::Const(..) => generic::per_row(e, *to, batch, sel, env)?,
            }
        }
        Expr::Cast { arg, to }
            if *to == SqlType::TEXT && {
                let k = arg_kind(arg, batch)?;
                k.is_integer() || matches!(k, TypeKind::Oid | TypeKind::Xid | TypeKind::Cid)
            } =>
        {
            match eval(arg, batch, sel, env)? {
                Val::Col(c) => match text::int_to_text(&c, batch.len)? {
                    Some(v) => v,
                    None => generic::per_row(e, ty()?, batch, sel, env)?,
                },
                Val::Const(..) => generic::per_row(e, ty()?, batch, sel, env)?,
            }
        }
        Expr::Cast { arg, to } | Expr::AssignCast { arg, to }
            if Func::rounding(to.kind).is_some() || to.kind == TypeKind::Date =>
        {
            let from = arg_kind(arg, batch)?;
            let mut v = eval(arg, batch, sel, env)?;
            if from != to.kind {
                match Func::casting(from, to.kind) {
                    Some(f) => v = f.kernel(&[v], batch.len, sel, env)?,
                    None => return generic::per_row(e, *to, batch, sel, env),
                }
            }
            if let Some(f) = Func::rounding(to.kind)
                && to.typmod >= 0
            {
                let typmod = Val::Const(Datum::Int4(to.typmod), SqlType::of(TypeKind::Int4));
                v = f.kernel(&[v, typmod], batch.len, sel, env)?;
            }
            typed(v, *to)
        }
        Expr::Unary {
            op: UnaryOp::Neg,
            arg,
        } if {
            let k = arg_kind(arg, batch)?;
            k.is_integer() || matches!(k, TypeKind::Float4 | TypeKind::Float8)
        } =>
        {
            match eval(arg, batch, sel, env)? {
                Val::Col(c) => match arith::neg(&c, batch.len, sel)? {
                    Some(v) => v,
                    None => generic::per_row(e, ty()?, batch, sel, env)?,
                },
                Val::Const(d, t) => Val::Const(if d.is_null() { d } else { ops::neg(&d)? }, t),
            }
        }
        Expr::Func { func, args } if func.has_kernel() => {
            if let Some(v) = access::steps(e, batch, sel, env)? {
                return Ok(v);
            }
            let (args, _held) = operands(args, batch, sel, env)?;
            func.kernel(&args, batch.len, sel, env)?
        }
        Expr::Array { op, args, ty } => {
            let (args, _held) = operands(args, batch, sel, env)?;
            op.kernel(&args, *ty, batch.len, sel, env)?
        }
        Expr::And(args) => logic::and_or(args, true, batch, sel, env)?,
        Expr::Or(args) => logic::and_or(args, false, batch, sel, env)?,
        Expr::Unary { op, arg } if *op != UnaryOp::Neg => {
            let v = eval(arg, batch, sel, env)?;
            logic::unary(*op, v, batch.len)?
        }
        Expr::Case {
            operand,
            whens,
            otherwise,
        } => {
            let arms = (operand.as_deref(), whens.as_slice(), otherwise.as_deref());
            choose::case(arms, ty()?, batch, sel, env)?
        }
        Expr::Coalesce(args) => choose::coalesce(args, ty()?, batch, sel, env)?,
        Expr::Extreme { greatest, args } => {
            choose::extreme(*greatest, args, ty()?, batch, sel, env)?
        }
        Expr::NullIf { left, right } => choose::null_if((left, right), batch, sel, env)?,
        _ => generic::per_row(e, ty()?, batch, sel, env)?,
    })
}

/// [`filter`] for a qual (`WHERE`, a scan filter, a join condition), as
/// Postgres's `ExecQual` runs it: a top-level `AND`'s arms are tested in
/// order, each on the rows every earlier arm found true, so a null arm
/// stops a row as a false one does.
pub fn qual(
    e: &Expr,
    batch: &Batch,
    sel: Sel<'_>,
    env: &Env<'_>,
    out: &mut Vec<u32>,
) -> Result<()> {
    if select::try_select(e, batch, sel, env, out) {
        return Ok(());
    }
    if let Expr::And(args) = e
        && args.len() > 1
    {
        let mut rows: Vec<u32> = Vec::with_capacity(sel.len());
        sel.for_each(|i| rows.push(i as u32));
        for a in args {
            qual(a, batch, Sel::Some(&rows), env, out)?;
            std::mem::swap(&mut rows, out);
            if rows.is_empty() {
                break;
            }
        }
        out.clear();
        out.extend_from_slice(&rows);
        return Ok(());
    }
    filter(e, batch, sel, env, out)
}

/// Evaluates a predicate and returns the selected rows where it is true,
/// as a boolean expression (an aggregate's `FILTER`): every `AND` arm runs
/// on every row.
pub fn filter(
    e: &Expr,
    batch: &Batch,
    sel: Sel<'_>,
    env: &Env<'_>,
    out: &mut Vec<u32>,
) -> Result<()> {
    if select::try_select(e, batch, sel, env, out) {
        return Ok(());
    }
    out.clear();
    match eval(e, batch, sel, env)? {
        Val::Const(Datum::Bool(true), _) => sel.for_each(|i| out.push(i as u32)),
        Val::Const(..) => {}
        Val::Col(c) => {
            let Values::Bool(v) = &c.values else {
                unreachable!("a predicate is boolean")
            };
            match &c.validity {
                None => select::select_true(v, sel, out),
                Some(valid) => sel.for_each(|i| {
                    if v[i] != 0 && valid.get(i) {
                        out.push(i as u32);
                    }
                }),
            }
        }
    }
    Ok(())
}

/// Whether a column of `from` is one of `to` under another name.
fn relabels(from: TypeKind, to: TypeKind) -> bool {
    let vector = from.vector_element().and_then(TypeKind::array);
    from.is_oid() && to.is_oid() || vector.is_some_and(|array| array == to)
}

/// `v` under the type `to`, of its own kind.
fn typed<'a>(v: Val<'a>, to: SqlType) -> Val<'a> {
    match v {
        // A `cidr` that becomes an `inet`.
        Val::Const(Datum::Packed(_, b), _) => Val::Const(Datum::Packed(to.kind, b), to),
        Val::Const(d, _) => Val::Const(d, to),
        Val::Col(c) if c.ty == to => Val::Col(c),
        Val::Col(c) => {
            let mut c = c.into_owned();
            c.ty = to;
            Val::Col(Cow::Owned(c))
        }
    }
}

/// The kind of a sub-expression, to choose a kernel before evaluating it.
fn arg_kind(arg: &Expr, batch: &Batch) -> Result<crate::types::TypeKind> {
    Ok(match arg {
        Expr::Column(i) => batch.columns[*i].ty.kind,
        _ => arg.ty(&schema_of(batch))?.kind,
    })
}

/// The batch's columns as a schema, for typing.
fn schema_of(batch: &Batch) -> Vec<crate::types::Field> {
    batch
        .columns
        .iter()
        .map(|c| crate::types::Field::new("", c.ty, true))
        .collect()
}

/// The AND of two optional validity bitmaps.
pub(crate) fn and_validity(a: Option<&Bitmap>, b: Option<&Bitmap>) -> Option<Bitmap> {
    match (a, b) {
        (None, None) => None,
        (Some(x), None) | (None, Some(x)) => Some(x.clone()),
        (Some(x), Some(y)) => {
            let mut z = x.clone();
            z.and_with(y);
            Some(z)
        }
    }
}

/// Whether the op is one the comparison kernels own.
pub(crate) fn is_distinct_op(op: BinaryOp) -> bool {
    matches!(op, BinaryOp::IsDistinctFrom | BinaryOp::IsNotDistinctFrom)
}

#[cfg(test)]
mod access_tests;
#[cfg(test)]
mod bpchar_tests;
#[cfg(test)]
mod choose_tests;
#[cfg(test)]
mod kernel_tests;
#[cfg(test)]
mod number_tests;
#[cfg(test)]
mod select_tests;
#[cfg(test)]
mod tests;
