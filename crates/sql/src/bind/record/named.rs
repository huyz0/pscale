//! The row types of tables and views by their names, and rows made of such a type.

use std::sync::Arc;

use super::super::{Binder, Relation};
use super::{Of, RowType, is_row};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{ArrayForm, Expr, Value};
use crate::resolve::Ctx;
use crate::types::{self, RECORD, SqlType, UNKNOWN};

pub(in crate::bind) fn null_of(ty: SqlType) -> Expr {
    Expr::Const {
        value: Value::Null,
        ty,
        slot: None,
    }
}

impl Binder<'_> {
    /// The type of the rows of a table or a view.
    pub(super) fn of_named(&mut self, of: &Of, fields: Vec<(Arc<str>, SqlType)>) -> SqlType {
        let (id, schema, name) = match of {
            Of::Neither | Of::Condition | Of::Using => {
                return self.row_type(RowType {
                    fields,
                    named: None,
                });
            }
            Of::Table(t) => (t.id, &t.schema, &t.name),
            Of::View(v) => (v.id, &v.schema, &v.name),
        };
        let visible = schema == "pg_catalog" || self.settings.search_path.contains(schema);
        let quoted = pscale_exec::func::quote_ident;
        let name = match visible {
            true => quoted(name),
            false => format!("{}.{}", quoted(schema), quoted(name)),
        };
        self.row_type(RowType {
            fields,
            named: Some((id, name)),
        })
    }

    /// The row type of the table or view that a type's name names, if one does; that of today, where
    /// a stored query names it.
    pub(in crate::bind) fn named_row_type(
        &mut self,
        schema: Option<&str>,
        name: &str,
    ) -> Option<SqlType> {
        let relation = self.relation(schema.unwrap_or_default(), name, -1).ok()?;
        let stored = self.stored.is_some();
        let (of, fields) = match relation {
            Relation::Table(t) => {
                let now = stored.then(|| self.catalog.table_by_id(t.id)).flatten();
                let t = now.unwrap_or(t);
                let shown = t.columns.iter().filter(|c| !c.is_hidden());
                let fields = shown.map(|c| (c.name.clone(), c.ty)).collect();
                (Of::Table(t), fields)
            }
            Relation::View(v) => {
                let now = stored.then(|| self.catalog.view_by_id(v.id)).flatten();
                let v = now.unwrap_or(v);
                let fields = { v.columns.iter() }.map(|c| (c.name.clone(), c.ty));
                let fields = fields.collect();
                (Of::View(v), fields)
            }
        };
        Some(self.of_named(&of, fields))
    }

    /// `coerce_record_to_complex`: `e` as a row of the table whose type `target` is.
    pub(in crate::bind) fn as_row_of(
        &mut self,
        e: Expr,
        target: SqlType,
        loc: i32,
    ) -> SqlResult<Expr> {
        if e.ty() == target {
            return Ok(e);
        }
        if let Expr::Const {
            value: Value::Null, ..
        } = e
        {
            return Ok(null_of(target));
        }
        let Some(row) = self.fields_in(target).cloned() else {
            return Err(SqlError::internal("a row type without fields"));
        };
        let wrong = |b: &Self, detail: Option<&str>| {
            let message = format!(
                "cannot cast type {} to {}",
                b.shown(e.ty()),
                b.shown(target)
            );
            let mut e = b.err_at(SqlState::CANNOT_COERCE, message, loc);
            e.detail = detail.map(Into::into);
            e
        };
        if !is_row(&e) {
            let from = e.ty().oid;
            let read = from == UNKNOWN || from == RECORD || types::category(from) == b'S';
            return Err(match read {
                true => SqlError::unsupported("this value as a row of a table"),
                false => wrong(self, None),
            });
        }
        let Expr::Array { args, .. } = &e else {
            return Err(SqlError::internal("a row"));
        };
        // A stored query has the columns of then.
        let (places, len) =
            { row.relation().and_then(|of| self.places_then(of)) }.unwrap_or_else(|| {
                let len = row.fields.len();
                ((0..len).map(Some).collect(), len)
            });
        match args.len().cmp(&len) {
            std::cmp::Ordering::Less => {
                return Err(wrong(self, Some("Input has too few columns.")));
            }
            std::cmp::Ordering::Greater => {
                return Err(wrong(self, Some("Input has too many columns.")));
            }
            std::cmp::Ordering::Equal => {}
        }
        let mut to = Vec::with_capacity(row.fields.len());
        for (at, (_, ty)) in places.into_iter().zip(&row.fields) {
            let Some(i) = at else {
                // Written back, it is one that no text has.
                let of_none = SqlType::new(UNKNOWN);
                to.push(null_of(if self.drawing.is_some() { of_none } else { *ty }));
                continue;
            };
            let arg = args[i].clone();
            let from = arg.ty();
            to.push(self.coerce(arg, *ty, Ctx::Explicit, loc)?.ok_or_else(|| {
                let detail = format!(
                    "Cannot cast type {} to {} in column {}.",
                    self.shown(from),
                    self.shown(*ty),
                    i + 1
                );
                wrong(self, Some(&detail))
            })?);
        }
        Ok(Expr::Array {
            form: ArrayForm::Row {
                names: row.fields.iter().map(|f| f.0.clone()).collect(),
                // Not a row that the text compares field by field.
                whole: Some("".into()),
                guarded: false,
            },
            args: to,
            ty: target,
        })
    }
}
