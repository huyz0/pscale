//! `||` of two texts or two `bytea`, by the batch.

use super::kernel::{Reader, Text, bytes};
use crate::batch::Sel;
use crate::error::Result;
use crate::eval::Val;
use crate::memory::MemoryBudget;
use crate::types::{Datum, SqlType, TypeKind};

/// The left of `args` followed by the right, over `n` rows.
pub(crate) fn concat(
    args: &[Val<'_>; 2],
    n: usize,
    sel: Sel<'_>,
    budget: Option<&MemoryBudget>,
) -> Result<Val<'static>> {
    let kind = match args[0].ty().kind {
        TypeKind::Bytea => TypeKind::Bytea,
        _ => TypeKind::Text,
    };
    if args.iter().any(|a| matches!(a, Val::Const(Datum::Null, _))) {
        return Ok(Val::Const(Datum::Null, SqlType::of(kind)));
    }
    // The bytes of either kind.
    let [l, r] = args.each_ref().map(Reader::<Text>::new);
    bytes(kind, args, n, sel, budget, |i, out| {
        let (l, r) = (l.get(i), r.get(i));
        let to = out.spare(l.len() + r.len())?;
        to.extend_from_slice(l);
        to.extend_from_slice(r);
        Ok(())
    })
}
