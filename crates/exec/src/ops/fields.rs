//! Which fields of a `jsonb` column expressions read. If they read nothing else of its documents, the scan below
//! copies those fields only ([`Operator::fields`]).

use super::{BoxedOp, Operator};
use crate::expr::{AggExpr, Expr, UnaryOp};
use crate::plan::SortKey;
use crate::types::TypeKind;

/// `jsonb -> text`, `jsonb ->> text`, `jsonb ? text` and `jsonb @> jsonb`: what each says of an object depends
/// on the fields that its second argument names.
const FIELDS: [u32; 4] = [3478, 3214, 4047, 4046];

/// Whether it has one value for all rows, which may be known when the first is read.
fn is_fixed(e: &Expr) -> bool {
    matches!(
        e,
        Expr::Literal { .. } | Expr::Param { .. } | Expr::InitRef { .. }
    )
}

/// What names the fields that `exprs` read of the documents in the column `at`; `None` if they read
/// anything else of it.
pub(super) fn of_column<'e>(
    exprs: impl IntoIterator<Item = &'e Expr>,
    at: usize,
) -> Option<Vec<Expr>> {
    let mut names = Vec::new();
    let mut others = 0i64;
    let is = |e: &Expr| matches!(e, Expr::Column(i) if *i == at);
    for e in exprs {
        e.visit(&mut |e| match e {
            Expr::Func { func, args } if FIELDS.contains(&func.oid()) => {
                if let [doc, name] = &args[..]
                    && is(doc)
                    && is_fixed(name)
                {
                    names.push(name.clone());
                    others -= 1;
                }
            }
            // A document with fewer fields is as much there.
            Expr::Unary {
                op: UnaryOp::IsNull | UnaryOp::IsNotNull,
                arg,
            } if is(arg) => others -= 1,
            e => others += i64::from(is(e)),
        });
    }
    (others == 0).then_some(names)
}

/// Tells `input` which fields alone `exprs`, all that its reader does with its rows, read.
pub(super) fn tell<'e>(
    input: &mut BoxedOp,
    exprs: impl IntoIterator<Item = &'e Expr, IntoIter: Clone>,
) {
    let exprs = exprs.into_iter();
    for at in 0..input.schema().len() {
        if input.schema()[at].ty.kind == TypeKind::Jsonb
            && let Some(names) = of_column(exprs.clone(), at)
        {
            input.fields(at, names);
        }
    }
}

/// What an aggregate reads of its input.
pub(super) fn of_agg(agg: &AggExpr) -> impl Iterator<Item = &Expr> + Clone {
    let AggExpr {
        func: _,
        arg,
        second,
        distinct: _,
        order,
        filter,
        // These read the group's keys.
        direct: _,
    } = agg;
    let one = arg.iter().chain(second).chain(filter);
    one.chain(order.iter().map(|k: &SortKey| &k.expr))
}

/// Passes on to `input` that its reader reads only these fields of a column, of which `own`, what
/// is between them, reads some too.
pub(super) fn pass<'e>(
    input: &mut dyn Operator,
    own: impl IntoIterator<Item = &'e Expr>,
    at: usize,
    mut names: Vec<Expr>,
) {
    if let Some(more) = of_column(own, at) {
        names.extend(more);
        input.fields(at, names);
    }
}
