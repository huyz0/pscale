//! Casts written as calls of a type's name (`func_get_detail`).

use crate::ir::Expr;
use crate::resolve::{self, Ctx, Path};
use crate::types::{RECORD, UNKNOWN, element_type, is_supported};

/// The type a call of its name with one argument casts it to, as `inet('::1')` does: one with
/// a cast that no function of just that argument comes before (`func_get_detail`).
pub(super) fn cast_by_name(name: &str, arg: &Expr) -> Option<u32> {
    let pg = crate::pgcat::pg();
    let ty = *pg.types_by_name.get(name)?;
    let from = arg.ty().oid;
    // No call casts a row.
    if from == RECORD {
        return None;
    }
    let functions = pg.procs_by_name.get(name);
    let exact = |&i: &usize| pg.procs[i].args == [from];
    if !is_supported(ty) || functions.is_some_and(|v| v.iter().any(exact)) {
        return None;
    }
    let casts = match (from, resolve::coercion_path(from, ty, Ctx::Explicit)) {
        (UNKNOWN, _) if !matches!(arg, Expr::Param { .. }) => true,
        // Two arrays are cast element by element, which no call does.
        _ if element_type(from).is_some() && element_type(ty).is_some() => from == ty,
        (_, Some(Path::Relabel | Path::Io)) => true,
        // The functions of casts have the name of their type: `int4(1.5)`.
        (_, Some(Path::Func(_))) => functions.is_none(),
        (_, None) => false,
    };
    casts.then_some(ty)
}

/// Whether no function of a type's name takes these arguments: those there are cast one value,
/// and none casts a type that this one becomes by itself.
pub(super) fn no_cast_by_name(name: &str, args: &[Expr]) -> bool {
    let pg = crate::pgcat::pg();
    let ([arg], Some(&ty)) = (args, pg.types_by_name.get(name)) else {
        return false;
    };
    let from = arg.ty().oid;
    let takes = |t: u32| {
        resolve::can_coerce(&[from], &[t], Ctx::Implicit)
            && matches!(
                resolve::coercion_path(t, ty, Ctx::Explicit),
                Some(Path::Func(_))
            )
    };
    from != UNKNOWN
        && from != RECORD
        && is_supported(from)
        && is_supported(ty)
        && !pg.types.keys().any(|t| takes(*t))
}
