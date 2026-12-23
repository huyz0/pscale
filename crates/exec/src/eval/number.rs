//! Casts from one type of number to another that may fail or round, each a loop over the selected
//! rows with the scalar casts' own steps.

use std::borrow::Cow;

use super::Val;
use crate::batch::{Column, Sel, Values};
use crate::error::Result;
use crate::scalar::numeric;
use crate::scalar::ops::{self, float_to_int, int_fits, int_out_of_range};
use crate::types::{Numeric, SqlType, TypeKind};

fn is_number(k: TypeKind) -> bool {
    k.is_integer() || matches!(k, TypeKind::Float4 | TypeKind::Float8 | TypeKind::Numeric)
}

/// Whether [`cast`] casts between these kinds.
pub(super) fn casts(from: TypeKind, to: TypeKind) -> bool {
    is_number(from) && is_number(to)
}

/// `f` of each selected value; the first error stops the batch.
fn map<S: Copy, T: Clone + Default>(
    v: &[S],
    c: &Column,
    sel: Sel<'_>,
    f: impl Fn(S) -> Result<T>,
) -> Result<Vec<T>> {
    if let (Sel::All(n), None) = (sel, &c.validity) {
        return v[..n].iter().map(|x| f(*x)).collect();
    }
    let mut out = vec![T::default(); v.len()];
    let mut res = Ok(());
    sel.for_each(|i| {
        if res.is_ok() && c.is_valid(i) {
            match f(v[i]) {
                Ok(v) => out[i] = v,
                Err(e) => res = Err(e),
            }
        }
    });
    res.map(|()| out)
}

/// A column of numbers as `to`; `None` for other casts.
pub(super) fn cast(c: &Column, to: SqlType, sel: Sel<'_>) -> Result<Option<Val<'static>>> {
    let k = to.kind;
    let modifier = to.precision_scale();
    let sized = |n: Numeric| match modifier {
        Some((p, s)) => numeric::apply_typmod(n, p, s),
        None => Ok(n),
    };
    // A value as an `i64` that fits the type, then cut to it.
    macro_rules! integers {
        ($v:expr, |$x:ident| $wide:expr) => {
            match k {
                TypeKind::Int2 => Values::I16(map($v, c, sel, |$x| Ok($wide? as i16))?),
                TypeKind::Int4 => Values::I32(map($v, c, sel, |$x| Ok($wide? as i32))?),
                _ => Values::I64(map($v, c, sel, |$x| $wide)?),
            }
        };
    }
    let fits = |x: i64| match int_fits(k, x) {
        true => Ok(x),
        false => Err(int_out_of_range(k)),
    };
    let values = match (&c.values, k) {
        (Values::I16(v), TypeKind::Numeric) => {
            Values::Numeric(map(v, c, sel, |x| sized(Numeric::from_i64(x.into())))?)
        }
        (Values::I32(v), TypeKind::Numeric) => {
            Values::Numeric(map(v, c, sel, |x| sized(Numeric::from_i64(x.into())))?)
        }
        (Values::I64(v), TypeKind::Numeric) => {
            Values::Numeric(map(v, c, sel, |x| sized(Numeric::from_i64(x)))?)
        }
        (Values::F32(v), TypeKind::Numeric) => {
            Values::Numeric(map(v, c, sel, |x| sized(numeric::from_f32(x)?))?)
        }
        (Values::F64(v), TypeKind::Numeric) => {
            Values::Numeric(map(v, c, sel, |x| sized(numeric::from_f64(x)?))?)
        }
        (Values::Numeric(v), TypeKind::Numeric) => Values::Numeric(map(v, c, sel, sized)?),
        (Values::Numeric(v), TypeKind::Float4) => Values::F32(map(v, c, sel, numeric::to_f32)?),
        (Values::Numeric(v), TypeKind::Float8) => Values::F64(map(v, c, sel, ops::to_float8)?),
        (Values::F64(v), TypeKind::Float4) => Values::F32(map(v, c, sel, ops::float8_to_float4)?),
        (Values::I16(v), _) if k.is_integer() => integers!(v, |x| fits(x.into())),
        (Values::I32(v), _) if k.is_integer() => integers!(v, |x| fits(x.into())),
        (Values::I64(v), _) if k.is_integer() => integers!(v, |x| fits(x)),
        (Values::F32(v), _) if k.is_integer() => integers!(v, |x| float_to_int(x.into(), k)),
        (Values::F64(v), _) if k.is_integer() => integers!(v, |x| float_to_int(x, k)),
        (Values::Numeric(v), _) if k.is_integer() => integers!(v, |x| ops::numeric_to_int(x, k)),
        _ => return Ok(None),
    };
    Ok(Some(Val::Col(Cow::Owned(Column {
        ty: to,
        values,
        validity: c.validity.clone(),
        charge: None,
    }))))
}
