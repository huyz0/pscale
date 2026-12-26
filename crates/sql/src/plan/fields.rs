//! Rows that are made only for their fields to be read.

use crate::ir::{ArrayForm, ColId, Expr, Rel};

/// Puts what a projection or a grouping picks fields of rows from in the place of its columns:
/// `(s.r).a` of `(SELECT t r FROM t) s` is `t.a`, and no row is made.
pub(super) fn read(rel: &mut Rel) {
    rel.inputs_mut().for_each(read);
    let (Rel::Project { input, .. } | Rel::Aggregate { input, .. }) = &*rel else {
        return;
    };
    let Rel::Project { exprs: made, .. } = input.as_ref() else {
        return;
    };
    let (mut read, mut all) = (Vec::new(), Vec::new());
    let mut simple = true;
    rel.each_expr(|e| {
        simple = simple && reads(e, made, &mut read);
        // One that a subquery reads is not seen above.
        e.columns(&mut all);
    });
    if !simple
        || all.len() != read.len()
        || !read.iter().any(|r| *r)
        || made.iter().any(|(_, e)| e.draws())
    {
        return;
    }
    let (Rel::Project { input, .. } | Rel::Aggregate { input, .. }) = rel else {
        return;
    };
    let Rel::Project {
        input: below,
        exprs,
    } = std::mem::replace(input.as_mut(), crate::bind::one_row())
    else {
        return;
    };
    **input = *below;
    let of = |id: ColId| Ok({ exprs.iter() }.find(|(c, _)| *c == id).map(|(_, e)| e));
    let mut room = usize::MAX;
    rel.each_expr_mut(|e| {
        // Every column it reads is one of `exprs`, as seen above.
        e.put(&of, &mut room);
    });
}

/// Whether what `e` reads of `made` costs nothing to say again: columns, and fields of rows of
/// such. Adds to `fields` whether each is a field.
fn reads(e: &Expr, made: &[(ColId, Expr)], fields: &mut Vec<bool>) -> bool {
    let is_col = |e: &Expr| matches!(e, Expr::Col { .. });
    let of = |id: ColId| made.iter().find(|(c, _)| *c == id).map(|(_, e)| e);
    if let Expr::Col { id, .. } = e {
        fields.push(false);
        return of(*id).is_some_and(is_col);
    }
    if let Expr::Array {
        form: ArrayForm::Field(..),
        args,
        ..
    } = e
        && let [Expr::Col { id, .. }] = &args[..]
    {
        fields.push(true);
        return matches!(of(*id), Some(Expr::Array {
            form: ArrayForm::Row { .. },
            args,
            ..
        }) if args.iter().all(is_col));
    }
    e.children().all(|e| reads(e, made, fields))
}
