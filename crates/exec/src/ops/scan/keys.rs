//! The keys and ends of ranges that a scan finds its rows by, evaluated when it opens.

use crate::error::Result;
use crate::expr::Expr;
use crate::memory::Reservation;
use crate::ops::KeyEnd;
use crate::plan::{KeyBound, KeyPart, PhysicalPlan, TableRef};
use crate::scalar::eval::{Env, eval_row};
use crate::types::Datum;
use crate::types::array::ArrayRef;

/// The values of a key prefix, `None` if one is null.
pub(super) fn key_values(exprs: &[Expr], env: &Env<'_>) -> Result<Option<Vec<Datum>>> {
    let values = exprs
        .iter()
        .map(|e| eval_row(e, &[], env))
        .collect::<Result<Vec<_>>>()?;
    Ok((!values.iter().any(Datum::is_null)).then_some(values))
}

/// The one row that `plan` reads if it reads no other, by its table and primary key: the key is of
/// constants and of parameters, which `param` knows by their numbers from 1.
pub fn sole_row(
    mut plan: &PhysicalPlan,
    param: impl Fn(usize) -> Option<Datum>,
) -> Option<(&TableRef, Vec<Datum>)> {
    loop {
        match plan {
            PhysicalPlan::Filter { input, .. } | PhysicalPlan::Project { input, .. } => {
                plan = input;
            }
            PhysicalPlan::PkGet { table, key, .. } => {
                let value = |e: &Expr| match e {
                    Expr::Literal { value, .. } => Some(value.clone()),
                    Expr::Param { index, .. } => param(*index as usize),
                    _ => None,
                };
                let key = key.iter().map(|e| value(e).filter(|v| !v.is_null()));
                return Some((table, key.collect::<Option<_>>()?));
            }
            _ => return None,
        }
    }
}

/// Every key that takes one value of each part; a null is a value of none. `room` pays for them
/// and for what the source makes of them.
pub(super) fn all_keys(
    parts: &[KeyPart],
    env: &Env<'_>,
    mut room: Option<&mut Reservation>,
) -> Result<Vec<Vec<Datum>>> {
    let mut keys = vec![Vec::with_capacity(parts.len())];
    for part in parts {
        let mut values = Vec::new();
        for e in part.exprs() {
            match (part, eval_row(e, &[], env)?) {
                (_, Datum::Null) => {}
                (KeyPart::Array(_), Datum::Array(a)) => {
                    values.extend(ArrayRef::of(&a).datums().filter(|v| !v.is_null()));
                }
                (_, v) => values.push(v),
            }
        }
        if let [value] = &values[..] {
            keys.iter_mut().for_each(|k| k.push(value.clone()));
            continue;
        }
        let each = 2 * (size_of::<Vec<Datum>>() + parts.len() * size_of::<Datum>());
        if let Some(room) = &mut room {
            room.grow((keys.len() * values.len()).saturating_mul(each))?;
        }
        let with = |k: Vec<Datum>| {
            let each = values.iter().map(move |v| {
                let mut k = k.clone();
                k.push(v.clone());
                k
            });
            each.collect::<Vec<_>>()
        };
        keys = keys.into_iter().flat_map(with).collect();
    }
    Ok(keys)
}

/// One end's values: `Ok(None)` if it is unbounded, `Err` for a null.
pub(super) type End = std::result::Result<Option<Vec<Datum>>, ()>;

pub(super) fn end_values(end: Option<&KeyBound>, env: &Env<'_>) -> Result<End> {
    Ok(match end {
        None => Ok(None),
        Some(b) => key_values(&b.values, env)?.map(Some).ok_or(()),
    })
}

pub(super) fn key_end<'a>(
    values: &'a Option<Vec<Datum>>,
    bound: &Option<KeyBound>,
) -> Option<KeyEnd<'a>> {
    let (values, bound) = (values.as_deref()?, bound.as_ref()?);
    Some(KeyEnd {
        values,
        inclusive: bound.inclusive,
    })
}

/// The end before the nulls of the column after the values of `lo` and `hi`; none if one of them
/// tests a column that the other does not, which leaves its nulls out.
pub(super) fn before_nulls(lo: Option<KeyEnd<'_>>, hi: Option<KeyEnd<'_>>) -> Option<Vec<Datum>> {
    let len = |e: Option<KeyEnd<'_>>| e.map_or(0, |e| e.values.len());
    let whole = |e: Option<KeyEnd<'_>>| e.is_none_or(|e| e.inclusive);
    let same = len(lo) == len(hi) && whole(lo) && whole(hi);
    let values = hi.map_or(&[][..], |e| e.values);
    same.then(|| values.iter().cloned().chain([Datum::Null]).collect())
}
