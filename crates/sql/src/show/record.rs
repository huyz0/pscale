//! Records and their fields (`RowExpr`, a whole-row `Var`, `FieldSelect`, `NullTest`).

use pscale_exec::func::quote_ident;

use super::names::Entry;
use super::{Kind, Printer};
use crate::error::{SqlError, SqlResult};
use crate::ir::{ArrayForm, Expr, Value};
use crate::types::{RECORD, RECORDARRAY, SqlType, UNKNOWN, type_name_with_typmod};

/// Whether `e` is written `t.*`.
pub(super) fn is_whole(e: &Expr) -> bool {
    matches!(e, Expr::Array { form: ArrayForm::Row { whole: Some(w), .. }, .. } if !w.is_empty())
}

impl Printer<'_> {
    pub(super) fn record(&mut self, form: &ArrayForm, args: &[Expr], ty: SqlType) -> SqlResult<()> {
        match (form, args) {
            (ArrayForm::Row { whole, .. }, _) if whole.as_ref().is_none_or(|w| w.is_empty()) => {
                self.push("ROW(");
                for (i, e) in args.iter().enumerate() {
                    self.push(if i > 0 { ", " } else { "" });
                    match e {
                        // A column that its table got later.
                        Expr::Const {
                            value: Value::Null,
                            ty: SqlType { oid: UNKNOWN, .. },
                            ..
                        } => self.push("NULL"),
                        _ => {
                            self.expr(e, true)?;
                            self.row_type(e)?;
                        }
                    }
                }
                self.push(")");
                if self.relation_of(ty).is_some() {
                    self.push("::");
                    self.type_name(ty);
                }
            }
            (ArrayForm::Row { whole, .. }, _) => {
                let entry = self.entry_with(args).and_then(|e| e.name.clone());
                let of = entry.or_else(|| whole.as_ref().map(|w| w.to_string()));
                self.push(&quote_ident(&of.unwrap_or_default()));
                self.push(".*");
            }
            (ArrayForm::Field(_, name), [of]) => {
                self.push("(");
                self.expr(of, false)?;
                self.push(").");
                self.push(&quote_ident(name));
            }
            (ArrayForm::AllNull(nulls), [of]) => self.grouped(|p| {
                p.part(of, true, Kind::Other, true)?;
                p.push(if *nulls { " IS NULL" } else { " IS NOT NULL" });
                Ok(())
            })?,
            _ => return Err(SqlError::internal("not a record")),
        }
        Ok(())
    }

    /// The type of `e`, which an entry of a list says of a whole row: `t.*` alone would be all of its
    /// columns (`get_rule_expr_toplevel`).
    pub(super) fn row_type(&mut self, e: &Expr) -> SqlResult<()> {
        let Expr::Array {
            form: ArrayForm::Row {
                whole: Some(of), ..
            },
            ty,
            ..
        } = e
        else {
            return Ok(());
        };
        if !of.is_empty() {
            self.push("::");
            self.type_name(*ty);
        }
        Ok(())
    }

    /// The table or view whose rows `ty` is of.
    fn relation_of(&self, ty: SqlType) -> Option<u32> {
        let at = usize::try_from(ty.typmod).ok()?;
        let rows = self.about.as_ref()?.rows;
        let is_record = matches!(ty.oid, RECORD | RECORDARRAY);
        rows.get(at).filter(|_| is_record)?.relation()
    }

    /// `format_type_with_typemod`, a table's row type being called what the table is today.
    pub(super) fn type_name(&mut self, ty: SqlType) {
        let named = self
            .relation_of(ty)
            .and_then(|id| self.relation_named(&id.to_string()));
        match named {
            Some(name) => {
                self.push(&name);
                self.push(if ty.oid == RECORDARRAY { "[]" } else { "" });
            }
            None => self.push(&type_name_with_typmod(ty)),
        }
    }

    /// The item of `FROM` that these are columns of, where a view is written.
    fn entry_with(&self, columns: &[Expr]) -> Option<&Entry> {
        let ids = columns.iter().filter_map(|e| match e {
            Expr::Col { id, .. } => Some(*id),
            _ => None,
        });
        let found = |id| {
            let mut levels = self.levels.iter().rev();
            levels.find_map(|l| Some(&l.entries.all[l.entries.find(id)?.0]))
        };
        ids.filter_map(found).next()
    }
}
