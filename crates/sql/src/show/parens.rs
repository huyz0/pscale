//! Which parentheses pretty text can do without (`isSimpleNode`).

use super::operator;
use crate::ir::{ArrayForm, Expr, Form};

/// What an expression is to the ones within it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Kind<'a> {
    /// An operator call, and its name if it has two operands.
    Op(Option<&'a str>),
    /// `AND`.
    And,
    /// `OR`.
    Or,
    /// `NOT`.
    Not,
    /// One that has its arguments between brackets and commas of its own.
    Brackets,
    /// Anything else.
    Other,
}

impl Kind<'_> {
    pub(super) fn of(e: &Expr) -> Kind<'static> {
        match e {
            Expr::Op { oid, args, .. } => Kind::Op((args.len() == 2).then(|| operator(*oid))),
            Expr::And(_) => Kind::And,
            Expr::Or(_) => Kind::Or,
            Expr::Not(_) | Expr::Distinct { negated: true, .. } => Kind::Not,
            Expr::Func {
                form: Form::Words | Form::Collated(_),
                ..
            }
            | Expr::Array {
                form: ArrayForm::Any { .. },
                ..
            } => Kind::Other,
            Expr::Func { .. }
            | Expr::Array { .. }
            | Expr::Coalesce { .. }
            | Expr::Extreme { .. }
            | Expr::NullIf { .. }
            | Expr::Case { .. } => Kind::Brackets,
            _ => Kind::Other,
        }
    }
}

/// Whether pretty text has parentheses around `e`, a part of one of kind `of` and its `first`.
pub(super) fn needs_parens(e: &Expr, of: Kind<'_>, first: bool) -> bool {
    match e {
        Expr::Cast { .. } if super::value::literal(e).is_some() => false,
        Expr::Cast {
            kind: crate::ir::CastKind::Func(_) | crate::ir::CastKind::Typmod { .. },
            ..
        } => false,
        Expr::Cast {
            form: Form::Keyword(_),
            ..
        } => false,
        Expr::Cast { arg, .. } => needs_parens(arg, Kind::Other, true),
        Expr::Op { .. } => match (Kind::of(e), of) {
            (Kind::Op(Some(op)), Kind::Op(Some(outer))) => match (binding(op), binding(outer)) {
                (Some(op), Some(outer)) => op < outer || (op == outer && !first),
                _ => true,
            },
            (_, Kind::Op(_) | Kind::Other) => true,
            _ => false,
        },
        Expr::IsNull { .. }
        | Expr::BoolTest { .. }
        | Expr::Distinct { negated: false, .. }
        | Expr::Subquery { .. } => {
            matches!(of, Kind::Op(_) | Kind::Other)
        }
        Expr::And(_) | Expr::Not(_) | Expr::Distinct { negated: true, .. } => {
            !matches!(of, Kind::And | Kind::Or | Kind::Brackets)
        }
        Expr::Or(_) => !matches!(of, Kind::Or | Kind::Brackets),
        Expr::InList { .. }
        | Expr::Func {
            form: Form::Collated(_),
            ..
        }
        | Expr::Array {
            form: ArrayForm::Any { .. },
            ..
        } => true,
        _ => false,
    }
}

/// How tightly a sign of arithmetic binds; other operators always have parentheses.
fn binding(op: &str) -> Option<u8> {
    match op {
        "+" | "-" => Some(0),
        "*" | "/" | "%" => Some(1),
        _ => None,
    }
}
