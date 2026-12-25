//! What a statement consists of, whichever it is: the relations it reads and its expressions.

use std::sync::Arc;

use super::{OutputColumn, Statement};
use crate::catalog::TableDef;
use crate::ir::{ColId, Expr, Rel};
use crate::types::SqlType;

impl Statement {
    /// Whether it writes, itself or in its `WITH`.
    pub(crate) fn writes(&self) -> bool {
        let mut found = self.table().is_some();
        for rel in self.sources().into_iter().flatten() {
            rel.walk(&mut |r| found |= matches!(r, Rel::Write(..)));
        }
        found
    }

    /// The table that it writes.
    pub(crate) fn table(&self) -> Option<&Arc<TableDef>> {
        match self {
            Statement::Select { .. } => None,
            Statement::Insert { table, .. }
            | Statement::Update { table, .. }
            | Statement::Delete { table, .. } => Some(table),
        }
    }

    /// The views whose `WITH CHECK OPTION` a new row is to pass.
    pub(crate) fn options(&self) -> &[String] {
        match self {
            Statement::Insert { options, .. } | Statement::Update { options, .. } => options,
            _ => &[],
        }
    }

    /// `RETURNING`.
    pub(crate) fn returning(&self) -> &[(OutputColumn, Expr)] {
        match self {
            Statement::Select { .. } => &[],
            Statement::Insert { returning, .. }
            | Statement::Update { returning, .. }
            | Statement::Delete { returning, .. } => returning,
        }
    }

    /// The columns of the rows that a write returns.
    pub(crate) fn returned(&self) -> Vec<(ColId, SqlType)> {
        let all = self.returning().iter();
        all.map(|(c, _)| (c.id, c.ty)).collect()
    }

    /// What it reads its rows from, and the update of an `ON CONFLICT` its own.
    pub(crate) fn sources(&self) -> [Option<&Rel>; 2] {
        match self {
            Statement::Insert {
                source, conflict, ..
            } => {
                let update = conflict.as_ref().and_then(|c| c.update.as_ref());
                [Some(source), update.and_then(|u| u.update.sources()[0])]
            }
            Statement::Select { rel: source, .. }
            | Statement::Update { source, .. }
            | Statement::Delete { source, .. } => [Some(source), None],
        }
    }

    /// The same, to be changed.
    pub(crate) fn sources_mut(&mut self) -> [Option<&mut Rel>; 2] {
        match self {
            Statement::Insert {
                source, conflict, ..
            } => {
                let update = conflict.as_mut().and_then(|c| c.update.as_mut());
                let met = update.and_then(|u| {
                    let [met, _] = u.update.sources_mut();
                    met
                });
                [Some(source), met]
            }
            Statement::Select { rel: source, .. }
            | Statement::Update { source, .. }
            | Statement::Delete { source, .. } => [Some(source), None],
        }
    }

    /// Calls `f` on every expression that is not of those relations.
    pub(crate) fn each_expr<'a>(&'a self, f: &mut dyn FnMut(&'a Expr)) {
        match self {
            Statement::Select { .. } => {}
            Statement::Insert {
                returning,
                check,
                conflict,
                ..
            } => {
                returning
                    .iter()
                    .map(|(_, e)| e)
                    .chain(check)
                    .for_each(&mut *f);
                let update = conflict.as_ref().and_then(|c| c.update.as_ref());
                update.iter().for_each(|u| u.update.each_expr(f));
            }
            Statement::Delete { returning, .. } => returning.iter().for_each(|(_, e)| f(e)),
            Statement::Update {
                assignments,
                returning,
                check,
                ..
            } => {
                assignments.iter().for_each(|(_, e)| f(e));
                returning.iter().map(|(_, e)| e).chain(check).for_each(f);
            }
        }
    }

    /// The same, to be changed.
    pub(crate) fn each_expr_mut(&mut self, f: &mut dyn FnMut(&mut Expr)) {
        match self {
            Statement::Select { .. } => {}
            Statement::Insert {
                returning,
                check,
                conflict,
                ..
            } => {
                let own = returning.iter_mut().map(|(_, e)| e).chain(check);
                own.for_each(&mut *f);
                let update = conflict.as_mut().and_then(|c| c.update.as_mut());
                update.into_iter().for_each(|u| u.update.each_expr_mut(f));
            }
            Statement::Delete { returning, .. } => returning.iter_mut().for_each(|(_, e)| f(e)),
            Statement::Update {
                assignments,
                returning,
                check,
                ..
            } => {
                assignments.iter_mut().for_each(|(_, e)| f(e));
                let own = returning.iter_mut().map(|(_, e)| e).chain(check);
                own.for_each(f);
            }
        }
    }
}
