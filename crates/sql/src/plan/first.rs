//! `DISTINCT ON` of columns that the conditions below it give one value: there is one stretch of
//! rows then, and its first row is all, as `create_final_distinct_paths` finds of keys that no
//! path has to sort by.

use super::estimate::is_eq;
use super::semi::holds_subquery;
use super::subquery::constant;
use crate::ir::{ColId, Expr, JoinKind, Rel, Value};
use crate::types;

/// The first rows of `input` in each stretch of equal `on`.
pub(super) fn first(input: Box<Rel>, on: Vec<Expr>) -> Rel {
    let one = |e: &Expr| matches!(e, Expr::Col { id, .. } if has_one_value(*id, &input));
    match on.iter().all(one) {
        true => Rel::Limit {
            input,
            limit: Some(constant(Value::Int(1), types::INT8)),
            offset: None,
        },
        false => Rel::First { input, on },
    }
}

/// Whether column `id` is the same in all rows of `rel`, by its conditions.
pub(super) fn has_one_value(id: ColId, rel: &Rel) -> bool {
    match rel {
        Rel::Filter { input, pred } => {
            let own = input.output();
            let varies = |e: &Expr| {
                let mut read = Vec::new();
                e.columns(&mut read);
                let of_input = read.iter().any(|c| own.iter().any(|(o, _)| o == c));
                of_input || e.is_volatile() || holds_subquery(e)
            };
            // Another column would have to be the same too; what is not of the input is.
            let fixed =
                |a: &Expr, b: &Expr| matches!(a, Expr::Col { id: x, .. } if *x == id) && !varies(b);
            let says = |e: &Expr| match e {
                Expr::Op { oid, args, .. } if is_eq(*oid) => {
                    matches!(&args[..], [a, b] if fixed(a, b) || fixed(b, a))
                }
                _ => false,
            };
            let said = match pred {
                Expr::And(all) => all.iter().any(says),
                e => says(e),
            };
            said || has_one_value(id, input)
        }
        Rel::Sort { input, .. }
        | Rel::Window { input, .. }
        | Rel::First { input, .. }
        | Rel::Limit { input, .. } => has_one_value(id, input),
        Rel::Project { input, exprs } => {
            let mut made = exprs.iter().filter(|(c, _)| *c == id);
            made.any(|(_, e)| match e {
                Expr::Col { id, .. } => has_one_value(*id, input),
                Expr::Const { .. } | Expr::Param { .. } => true,
                _ => false,
            })
        }
        // The keys of a grouping are those of its rows.
        Rel::Aggregate { input, groups, .. } => {
            let mut keys = groups.iter().filter(|(c, _)| *c == id);
            keys.any(|(_, e)| matches!(e, Expr::Col { id, .. } if has_one_value(*id, input)))
        }
        Rel::Join {
            kind, left, right, ..
        } => match kind {
            JoinKind::Inner => has_one_value(id, left) || has_one_value(id, right),
            JoinKind::Left | JoinKind::Semi | JoinKind::Anti => has_one_value(id, left),
            JoinKind::Right => has_one_value(id, right),
            _ => false,
        },
        _ => false,
    }
}
