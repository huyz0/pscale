//! An expression's type and parts.

use super::{Expr, SubqueryKind};
use crate::types::SqlType;

impl Expr {
    /// The expression's type.
    pub fn ty(&self) -> SqlType {
        use crate::types::BOOL;
        match self {
            Expr::Col { ty, .. }
            | Expr::Const { ty, .. }
            | Expr::Param { ty, .. }
            | Expr::Cast { ty, .. }
            | Expr::Op { ty, .. }
            | Expr::Func { ty, .. }
            | Expr::Set { ty, .. }
            | Expr::Array { ty, .. }
            | Expr::Case { ty, .. }
            | Expr::Coalesce { ty, .. }
            | Expr::Extreme { ty, .. }
            | Expr::NullIf { ty, .. }
            | Expr::Agg { ty, .. }
            | Expr::Window { ty, .. }
            | Expr::Init { ty, .. }
            | Expr::Subplan { ty, .. }
            | Expr::Subquery { ty, .. } => *ty,
            Expr::And(_)
            | Expr::Or(_)
            | Expr::Not(_)
            | Expr::IsNull { .. }
            | Expr::BoolTest { .. }
            | Expr::Distinct { .. }
            | Expr::InList { .. } => SqlType::new(BOOL),
        }
    }

    /// Calls `f` on this expression and each one inside it, subqueries' own expressions
    /// excluded.
    pub fn visit(&self, f: &mut impl FnMut(&Expr)) {
        f(self);
        self.children().for_each(|c| c.visit(f));
    }

    /// The direct sub-expressions.
    pub fn children(&self) -> Box<dyn Iterator<Item = &Expr> + '_> {
        match self {
            Expr::Col { .. }
            | Expr::Const { .. }
            | Expr::Param { .. }
            | Expr::Agg { .. }
            | Expr::Window { .. }
            | Expr::Init { .. } => Box::new(std::iter::empty()),
            Expr::Cast { arg, .. }
            | Expr::Not(arg)
            | Expr::IsNull { arg, .. }
            | Expr::BoolTest { arg, .. } => Box::new(std::iter::once(&**arg)),
            Expr::Op { args, .. }
            | Expr::Func { args, .. }
            | Expr::Set { args, .. }
            | Expr::Subplan { args, .. }
            | Expr::Array { args, .. }
            | Expr::And(args)
            | Expr::Or(args)
            | Expr::Distinct { args, .. }
            | Expr::Coalesce { args, .. }
            | Expr::Extreme { args, .. }
            | Expr::NullIf { args, .. } => Box::new(args.iter()),
            Expr::Case {
                operand,
                whens,
                otherwise,
                ..
            } => Box::new(
                operand
                    .iter()
                    .map(|(e, _)| &**e)
                    .chain(whens.iter().flat_map(|(c, r)| [c, r]))
                    .chain(otherwise.as_deref()),
            ),
            Expr::InList { arg, list, .. } => Box::new(std::iter::once(&**arg).chain(list)),
            Expr::Subquery { kind, .. } => match kind {
                SubqueryKind::Any { args, .. } => Box::new(args.iter()),
                _ => Box::new(std::iter::empty()),
            },
        }
    }

    /// Mutable access to the direct sub-expressions.
    pub fn children_mut(&mut self) -> Vec<&mut Expr> {
        match self {
            Expr::Col { .. }
            | Expr::Const { .. }
            | Expr::Param { .. }
            | Expr::Agg { .. }
            | Expr::Window { .. }
            | Expr::Init { .. } => Vec::new(),
            Expr::Cast { arg, .. }
            | Expr::Not(arg)
            | Expr::IsNull { arg, .. }
            | Expr::BoolTest { arg, .. } => vec![&mut **arg],
            Expr::Op { args, .. }
            | Expr::Func { args, .. }
            | Expr::Set { args, .. }
            | Expr::Subplan { args, .. }
            | Expr::Array { args, .. }
            | Expr::And(args)
            | Expr::Or(args)
            | Expr::Distinct { args, .. }
            | Expr::Coalesce { args, .. }
            | Expr::Extreme { args, .. }
            | Expr::NullIf { args, .. } => args.iter_mut().collect(),
            Expr::Case {
                operand,
                whens,
                otherwise,
                ..
            } => {
                let mut v: Vec<&mut Expr> = Vec::new();
                v.extend(operand.as_mut().map(|(e, _)| &mut **e));
                for (c, r) in whens.iter_mut() {
                    v.push(c);
                    v.push(r);
                }
                v.extend(otherwise.as_deref_mut());
                v
            }
            Expr::InList { arg, list, .. } => {
                let mut v = vec![&mut **arg];
                v.extend(list.iter_mut());
                v
            }
            Expr::Subquery { kind, .. } => match kind {
                SubqueryKind::Any { args, .. } => args.iter_mut().collect(),
                _ => Vec::new(),
            },
        }
    }
}
