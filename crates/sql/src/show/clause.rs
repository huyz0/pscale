//! `DISTINCT` and the clauses of locks, as a view's query has them.

use pscale_exec::func::quote_ident;
use pscale_exec::plan::IfHeld;

use super::Printer;
use crate::bind::drawn::Select;
use crate::bind::locks::{Locked, words};
use crate::error::{SqlError, SqlResult};
use crate::ir::{CastKind, Expr};

impl<'a> Printer<'a> {
    pub(super) fn distinct(&mut self, s: &'a Select) -> SqlResult<()> {
        self.push(if s.distinct { " DISTINCT" } else { "" });
        for (i, at) in s.first_of.iter().enumerate() {
            self.push(if i > 0 { ", " } else { " DISTINCT ON (" });
            self.key(&s.targets[*at].expr)?;
        }
        self.push(if s.first_of.is_empty() { "" } else { ")" });
        Ok(())
    }

    pub(super) fn locks(&mut self, all: &[Locked]) -> SqlResult<()> {
        for l in all {
            let entries = &self.level()?.entries;
            let name = entries.all.get(l.at).and_then(|e| e.name.as_deref());
            let name = name.ok_or_else(|| SqlError::internal("a locked item is not known"))?;
            let name = quote_ident(name);
            self.clause(&format!(" {}", words(l.strength)), 0);
            self.push(&format!(" OF {name}"));
            self.push(match l.held {
                IfHeld::Wait => "",
                IfHeld::Skip => " SKIP LOCKED",
                IfHeld::Fail => " NOWAIT",
            });
        }
        Ok(())
    }
}

/// Whether `e` is a call for the grammar of `GROUP BY` and `ORDER BY`.
pub(super) fn is_call(e: &Expr) -> bool {
    match e {
        Expr::Func { form, .. } => !matches!(
            form,
            crate::ir::Form::Keyword(_) | crate::ir::Form::Collated(_)
        ),
        Expr::Cast { kind, .. } => matches!(kind, CastKind::Func(_) | CastKind::Typmod { .. }),
        Expr::Array { form, .. } => matches!(form, crate::ir::ArrayForm::Variadic(_)),
        Expr::Agg { .. } | Expr::Window { .. } | Expr::Set { .. } => true,
        _ => false,
    }
}
