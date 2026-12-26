//! The fields of rows (`ParseComplexProjection`, `ExpandRowReference`).

use std::sync::Arc;

use super::super::Binder;
use super::{RowType, pick};
use crate::error::{SqlResult, SqlState};
use crate::ir::{ArrayForm, Expr};
use crate::types::RECORD;

impl Binder<'_> {
    /// The fields of the records that `e` gives, where Postgres knows them: not those of what
    /// computes one of no table.
    pub(in crate::bind) fn fields_of(&self, e: &Expr) -> Option<Arc<RowType>> {
        let row = self.fields_in(e.ty()).filter(|_| e.ty().oid == RECORD)?;
        let plain = matches!(
            e,
            Expr::Col { .. }
                | Expr::Array {
                    form: ArrayForm::Row { .. },
                    ..
                }
        );
        (plain || row.named.is_some()).then(|| Arc::clone(row))
    }

    /// Every field of `e`, which gives records: its name and it.
    pub(in crate::bind) fn all_fields(&mut self, e: &Expr) -> Option<Vec<(Arc<str>, Expr)>> {
        let row = self.fields_of(e)?;
        let of = row.named.as_ref().map(|n| n.0);
        if let Some(of) = of.filter(|_| self.named.is_some()) {
            row.fields.iter().for_each(|f| self.note_field(of, &f.0));
        }
        let one = |(was, now): (Arc<str>, Arc<str>)| {
            let at = row.fields.iter().position(|f| f.0 == now)?;
            Some((was, pick(e.clone(), at, &now, row.fields[at].1)))
        };
        Some(match of.and_then(|of| self.fields_then(of)) {
            Some(then) => then.into_iter().filter_map(one).collect(),
            None => { row.fields.iter().enumerate() }
                .map(|(i, f)| (f.0.clone(), pick(e.clone(), i, &f.0, f.1)))
                .collect(),
        })
    }

    /// `ParseComplexProjection`: field `name` of `e`, which gives records.
    pub(in crate::bind) fn field(&mut self, e: Expr, name: &str, loc: i32) -> SqlResult<Expr> {
        let row = self.fields_of(&e);
        let of = row.as_ref().and_then(|r| r.named.as_ref());
        let of = of.map(|n| n.0);
        let then = of.and_then(|of| self.fields_then(of));
        let now = then.and_then(|all| Some(all.into_iter().find(|f| *f.0 == *name)?.1));
        let name = now.as_deref().unwrap_or(name);
        if let Some(of) = of {
            self.note_field(of, name);
        }
        let at = row
            .as_ref()
            .and_then(|r| r.fields.iter().position(|f| *f.0 == *name));
        if let (Some(row), Some(at)) = (&row, at) {
            return Ok(pick(e, at, &row.fields[at].0, row.fields[at].1));
        }
        let message = match row.and_then(|r| r.named.clone()) {
            Some((_, of)) => format!("column \"{name}\" not found in data type {of}"),
            None => format!("could not identify column \"{name}\" in record data type"),
        };
        Err(self.err_at(SqlState::UNDEFINED_COLUMN, message, loc))
    }
}
