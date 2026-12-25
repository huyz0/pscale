//! Subqueries whose values others are looked up in: `x = ANY (SELECT ..)` as a value, and an `EXISTS`
//! whose condition is that a value of it equals one of the row around it.

use pscale_exec::expr::{BinaryOp, Expr as X};

use super::estimate::is_eq;
use super::subquery::Inits;
use super::{lower, semi};
use crate::ir::{CastKind, ColId, Expr, Form, Rel};
use crate::types::{BOOL, INT2, INT4, INT8, Oid, SqlType};

/// Bytes of an integer.
fn size(ty: Oid) -> Option<u32> {
    match ty {
        INT2 => Some(2),
        INT4 => Some(4),
        INT8 => Some(8),
        _ => None,
    }
}

/// The integer `e` as a `ty`, which is as wide or wider.
fn widened(e: Expr, ty: SqlType) -> Expr {
    let by = match (e.ty().oid, ty.oid) {
        (INT2, INT4) => 313,
        (INT2, INT8) => 754,
        (INT4, INT8) => 481,
        _ => return e,
    };
    Expr::Cast {
        arg: Box::new(e),
        ty,
        kind: CastKind::Func(by),
        form: Form::Plain,
    }
}

/// `a` and `b` as values that `op` finds equal if they are alike as a hash table finds it.
fn alike(op: Oid, a: Expr, b: Expr) -> Option<(Expr, Expr)> {
    if let (Some(x), Some(y)) = (size(a.ty().oid), size(b.ty().oid)) {
        let ty = if x < y { b.ty() } else { a.ty() };
        return is_eq(op).then(|| (widened(a, ty), widened(b, ty)));
    }
    let layout: [ColId; 2] = [0, 1];
    let column = |id: ColId, e: &Expr| Expr::Col { id, ty: e.ty() };
    let test = Expr::Op {
        oid: op,
        args: vec![column(0, &a), column(1, &b)],
        ty: SqlType::new(BOOL),
    };
    let test = lower::Lowerer { layout: &layout }.expr(&test).ok()?;
    let is = matches!(
        test,
        X::Binary {
            op: BinaryOp::Eq,
            ..
        }
    );
    let kind = |e: &Expr| lower::ty(e.ty()).ok().map(|t| t.kind);
    (is && kind(&a).is_some() && kind(&a) == kind(&b)).then_some((a, b))
}

/// What to look for among the values of `rel` for whether `arg op x` holds for its one column `x`.
pub(super) fn equal(op: Oid, arg: &Expr, rel: &mut Rel, init: &mut Inits) -> Option<Expr> {
    let (id, ty) = rel.output().first().copied()?;
    let (key, value) = alike(op, arg.clone(), Expr::Col { id, ty })?;
    if value.ty() != ty {
        let input = std::mem::replace(rel, crate::bind::one_row());
        *rel = Rel::Project {
            input: Box::new(input),
            exprs: vec![(init.new_col(), value)],
        };
    }
    Some(key)
}

/// Whether `e` is a column, or one made wider: what cannot fail.
fn is_plain(e: &Expr) -> bool {
    match e {
        Expr::Col { .. } => true,
        Expr::Cast { arg, .. } => {
            let from = size(arg.ty().oid).zip(size(e.ty().oid));
            from.is_some_and(|(from, to)| from <= to) && is_plain(arg)
        }
        _ => false,
    }
}

/// For `rel`, of which it is asked whether it has a row: the value of the row around it and the values
/// of which it is one if so, when that is all that the two have to do with one another
/// (`convert_EXISTS_to_ANY`).
pub(super) fn by_value(rel: &Rel, init: &mut Inits) -> Option<(Expr, Rel)> {
    let Rel::Limit { input, .. } = rel else {
        return None;
    };
    let mut free = Vec::new();
    input.free_columns(&mut free);
    if free.is_empty() || input.draws() {
        return None;
    }
    let (within, mut tests) = semi::decorrelate((**input).clone(), &free)?;
    let (Some(Expr::Op { oid, args, .. }), true) = (tests.pop(), tests.is_empty()) else {
        return None;
    };
    let [a, b] = <[Expr; 2]>::try_from(args).ok()?;
    let reads = |e: &Expr, outer: bool| {
        let mut all = Vec::new();
        e.columns(&mut all);
        !all.is_empty() && all.iter().all(|id| free.contains(id) == outer)
    };
    let (key, value) = match (reads(&a, true), reads(&b, true)) {
        (true, false) if reads(&b, false) => (a, b),
        (false, true) if reads(&a, false) => (b, a),
        _ => return None,
    };
    let (key, value) = alike(oid, key, value)?;
    let values = Rel::Project {
        input: Box::new(within),
        exprs: vec![(init.new_col(), value)],
    };
    is_plain(&key).then_some((key, values))
}
