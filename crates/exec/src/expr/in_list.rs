//! `IN` as Postgres plans it: one test against an array, or a chain of comparisons.

use super::fold::{Folding, is_const};
use super::{BinaryOp, Expr};
use crate::arrays::{ArrayOp, Test};
use crate::error::Result;
use crate::types::array::tag;
use crate::types::{Field, SqlType};

/// `arg [NOT] IN (list)`, folded: over constants, `= ANY` or `<> ALL` of an array of them,
/// which is looked up in and not walked.
pub(super) fn in_list(
    arg: Expr,
    list: Vec<Expr>,
    negated: bool,
    input: &[Field],
    folding: &Folding<'_>,
) -> Result<Expr> {
    let kind = tag(arg.ty(input)?.kind);
    let mut alike = true;
    for e in &list {
        alike &= is_const(e) && tag(e.ty(input)?.kind) == kind;
    }
    let array = match kind.array() {
        Some(k) if alike && !is_const(&arg) => SqlType::of(k),
        _ => {
            let arg = Box::new(arg);
            return Ok(Expr::InList { arg, list, negated });
        }
    };
    let list = Expr::Array {
        op: ArrayOp::Build { nested: false },
        args: list,
        ty: array,
    };
    let op = if negated { BinaryOp::Ne } else { BinaryOp::Eq };
    Ok(Expr::Array {
        op: ArrayOp::Any {
            test: Test::Op(op),
            all: negated,
        },
        args: vec![arg, folding.value(list, array)?],
        ty: SqlType::BOOL,
    })
}

impl Expr {
    /// Rewrites every `IN` list as Postgres's parser does
    /// (`transformAExprIn`): when more than one element reads no column,
    /// those become one array comparison (`= ANY`, every element
    /// evaluated), and each element that reads a column becomes its own
    /// `=` (`<>` for `NOT IN`), joined by `OR` (`AND`) after it, evaluated
    /// lazily. The planner calls this when it lowers `IN`.
    pub fn lower_in_lists(&self) -> Expr {
        let mut e = self.clone();
        e.lower_in_place();
        e
    }

    fn lower_in_place(&mut self) {
        match self {
            Expr::Column(_) | Expr::Literal { .. } | Expr::Param { .. } | Expr::InitRef { .. } => {}
            Expr::Unary { arg, .. } | Expr::Cast { arg, .. } | Expr::AssignCast { arg, .. } => {
                arg.lower_in_place()
            }
            Expr::Binary { left, right, .. } | Expr::NullIf { left, right } => {
                left.lower_in_place();
                right.lower_in_place();
            }
            Expr::And(args)
            | Expr::Or(args)
            | Expr::Func { args, .. }
            | Expr::Array { args, .. }
            | Expr::Extreme { args, .. }
            | Expr::Coalesce(args) => {
                args.iter_mut().for_each(Expr::lower_in_place);
            }
            Expr::Case {
                operand,
                whens,
                otherwise,
            } => {
                operand
                    .iter_mut()
                    .chain(otherwise.iter_mut())
                    .for_each(|e| e.lower_in_place());
                for (w, t) in whens {
                    w.lower_in_place();
                    t.lower_in_place();
                }
            }
            Expr::InList { arg, list, negated } => {
                arg.lower_in_place();
                list.iter_mut().for_each(Expr::lower_in_place);
                let reads_columns = |e: &Expr| {
                    let mut c = false;
                    e.visit(&mut |x| c |= matches!(x, Expr::Column(_)));
                    c
                };
                let op = if *negated { BinaryOp::Ne } else { BinaryOp::Eq };
                let mut parts = Vec::new();
                let nonvars = list.iter().filter(|e| !reads_columns(e)).count();
                let singles: Vec<Expr> = if nonvars > 1 {
                    let (vars, consts): (Vec<Expr>, Vec<Expr>) =
                        list.drain(..).partition(|e| reads_columns(e));
                    parts.push(Expr::InList {
                        arg: arg.clone(),
                        list: consts,
                        negated: *negated,
                    });
                    vars
                } else {
                    // Every element its own comparison, in the order written.
                    std::mem::take(list)
                };
                for e in singles {
                    parts.push((**arg).clone().binary(op, e));
                }
                *self = match parts.len() {
                    1 => parts.pop().expect("one part"),
                    _ if *negated => Expr::And(parts),
                    _ => Expr::Or(parts),
                };
            }
        }
    }
}
