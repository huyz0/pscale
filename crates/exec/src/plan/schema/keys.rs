//! That what an index is asked fits its columns.

use super::super::{Beside, KeyPart, PhysicalPlan, Test};
use super::{check_fits, column, mismatch, same_values};
use crate::error::Result;
use crate::expr::Expr;
use crate::types::{SqlType, TypeKind};

/// `e` can be compared with a key of type `ty`: as [`check_fits`], or an `inet` with a `cidr`,
/// whose bytes order alike.
pub(super) fn check_key(e: &Expr, ty: SqlType) -> Result<()> {
    match (e.ty(&[])?.kind, ty.kind) {
        (TypeKind::Inet, TypeKind::Cidr) => Ok(()),
        _ => check_fits(e, &[], ty),
    }
}

/// `beside` are conditions on the table that `plan` reads.
pub(super) fn check_beside(plan: &PhysicalPlan, beside: &[Beside]) -> Result<()> {
    match plan {
        PhysicalPlan::SeqScan { table, .. } => beside.iter().try_for_each(|b| {
            let ty = column(&table.columns, b.column)?.ty;
            match &b.test {
                Test::Is(_, part) => check_part(part, ty),
                Test::IsNull | Test::IsNotNull => Ok(()),
            }
        }),
        _ => match plan.children().first() {
            Some(below) => check_beside(below, beside),
            None => Err(mismatch("a search of no table".into())),
        },
    }
}

/// `part` gives what can be compared with a key of type `ty`.
pub(super) fn check_part(part: &KeyPart, ty: SqlType) -> Result<()> {
    match part {
        KeyPart::Array(e) => check_elements(e, ty),
        _ => part.exprs().iter().try_for_each(|e| check_key(e, ty)),
    }
}

/// `e` is an array of what can be compared with a key of type `ty`.
fn check_elements(e: &Expr, ty: SqlType) -> Result<()> {
    let array = e.ty(&[])?;
    let fits = array.kind.element().is_some_and(|k| {
        (k, ty.kind) == (TypeKind::Inet, TypeKind::Cidr) || same_values(SqlType::of(k), ty)
    });
    if fits {
        return Ok(());
    }
    Err(mismatch(format!("no element of {array} is a key of {ty}")))
}
