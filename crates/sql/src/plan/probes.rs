//! Conjuncts that a key column can answer with several values: `c IN (…)`, `c = ANY (array)` and
//! `c = 1 OR c = 2`, which Postgres reads as one index scan for each value.

use pscale_exec::arrays::{ArrayOp, Test};
use pscale_exec::expr::{BinaryOp, Expr as X};
use pscale_exec::plan::KeyPart;
use pscale_exec::types::array::ArrayRef;
use pscale_exec::types::{Datum, Field, SqlType};

use super::paths::{column, fixed, key_test};

/// The column that `e` wants equal to one of several values, each the same for every row and of the
/// column's type, and those values.
pub(super) fn any_of(e: &X, cols: &[Field]) -> Option<(usize, KeyPart)> {
    match e {
        X::InList {
            arg,
            list,
            negated: false,
        } => {
            let c = column(arg, cols)?;
            let key = arg.ty(cols).ok()?;
            let of = |v: &X| fixed(v) && v.ty(cols).is_ok_and(|t| t.same_kind(key));
            list.iter()
                .all(of)
                .then(|| (c, KeyPart::List(list.clone())))
        }
        X::Array {
            op:
                ArrayOp::Any {
                    test: Test::Op(BinaryOp::Eq),
                    all: false,
                },
            args,
            ..
        } => {
            let [value, array] = &args[..] else {
                return None;
            };
            let c = column(value, cols)?;
            let key = value.ty(cols).ok()?;
            let element = array.ty(cols).ok()?.kind.element()?;
            let same = fixed(array) && SqlType::of(element).same_kind(key);
            same.then(|| (c, KeyPart::Array(array.clone())))
        }
        X::Or(arms) => {
            let mut of = None;
            let mut all = Vec::with_capacity(arms.len());
            for arm in arms {
                let c = match (key_test(arm, cols), any_of(arm, cols)) {
                    (Some((c, BinaryOp::Eq, v)), _) => {
                        all.push(v.clone());
                        c
                    }
                    (_, Some((c, KeyPart::List(values)))) => {
                        all.extend(values);
                        c
                    }
                    (_, Some((c, KeyPart::Array(a)))) => {
                        all.extend(elements(&a)?);
                        c
                    }
                    _ => return None,
                };
                if *of.get_or_insert(c) != c {
                    return None;
                }
            }
            Some((of?, KeyPart::List(all)))
        }
        _ => None,
    }
}

/// The elements of an array known now.
fn elements(array: &X) -> Option<impl Iterator<Item = X>> {
    let X::Literal {
        value: Datum::Array(b),
        ty,
    } = array
    else {
        return None;
    };
    let ty = ty.element()?;
    let values: Vec<Datum> = ArrayRef::new(b)?.datums().collect();
    Some(
        values
            .into_iter()
            .map(move |value| X::Literal { value, ty }),
    )
}
