//! Sequences in statements: one read as a table, and identity columns, whose numbers a statement
//! gives only by asking for it (`rewriteTargetListIU`).

use std::borrow::Cow;

use pg_query::protobuf::RangeVar;

use super::{Binder, Item, ScopeCol, check};
use crate::catalog::{ColumnDef, TableDef};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{Expr, Rel};
use crate::types::{BOOL, INT8, SqlType};

/// Whether a column takes the numbers of its sequence, whatever it is given.
const USER: i32 = 2;
/// Whether it takes what it is given.
const SYSTEM: i32 = 3;

/// The default of a column as text: an identity column's is its sequence's next number.
pub(super) fn default_text(c: &ColumnDef) -> Option<Cow<'_, str>> {
    let next = |id| Cow::Owned(format!("pg_catalog.nextval('{id}'::pg_catalog.regclass)"));
    let given = c.default.as_deref().map(Cow::Borrowed);
    given.or_else(|| c.identity.map(|i| next(i.sequence)))
}

fn generated(column: &str, may: &str) -> SqlError {
    let e = format!("{may} column \"{column}\"");
    SqlError::new(SqlState::GENERATED_ALWAYS, e).with_detail(format!(
        "Column \"{column}\" is an identity column defined as GENERATED ALWAYS."
    ))
}

/// The first of columns `given` that is `GENERATED ALWAYS`.
fn first_always(table: &TableDef, given: impl Iterator<Item = usize>) -> Option<&ColumnDef> {
    let always = |i: &usize| table.columns[*i].identity.is_some_and(|i| i.always);
    given.filter(always).min().map(|i| &table.columns[i])
}

impl Binder<'_> {
    /// Whether an `INSERT` with the clause `overriding` puts what columns `given` of `table` are given
    /// into them: if not, those that are identity columns get their default. One that always is its
    /// sequence's takes nothing else without a clause; of several the table's first is told of.
    pub(super) fn takes_given(
        &mut self,
        table: &TableDef,
        given: impl Iterator<Item = usize>,
        overriding: i32,
    ) -> bool {
        if !matches!(overriding, USER | SYSTEM)
            && let Some(c) = first_always(table, given)
        {
            let e = generated(&c.name, "cannot insert a non-DEFAULT value into");
            self.pending
                .get_or_insert(e.with_hint("Use OVERRIDING SYSTEM VALUE to override."));
        }
        overriding != USER
    }

    /// An `UPDATE` sets columns `given` of `table` to something other than their defaults.
    pub(super) fn set_given(&mut self, table: &TableDef, given: impl Iterator<Item = usize>) {
        if let Some(c) = first_always(table, given) {
            let e = format!("column \"{}\" can only be updated to DEFAULT", c.name);
            let detail = generated(&c.name, "").detail.unwrap_or_default();
            let e = SqlError::new(SqlState::GENERATED_ALWAYS, e).with_detail(detail);
            self.pending.get_or_insert(e);
        }
    }

    /// The sequence that `r` names, and its schema.
    pub(super) fn sequence_named(&mut self, schema: &str, name: &str) -> Option<(u32, String)> {
        if let Some(id) = self.stored_id(schema, name) {
            return Some((id, self.catalog.sequence_schema(id)?));
        }
        let find = |s: &str| Some((self.catalog.sequence(s, name)?, s.to_string()));
        let found = match schema {
            "" => self.settings.search_path.iter().find_map(|s| find(s)),
            s => find(s),
        };
        if let Some((id, _)) = &found {
            self.note_id(schema, name, *id);
        }
        found
    }

    /// A sequence in `FROM`: one row that says how far it is.
    pub(super) fn sequence_item(
        &mut self,
        r: &RangeVar,
        (id, schema): (u32, String),
    ) -> SqlResult<(Rel, Vec<Item>)> {
        const COLUMNS: [(&str, u32); 3] =
            [("last_value", INT8), ("log_cnt", INT8), ("is_called", BOOL)];
        let given = r.alias.as_ref().map(|a| a.aliasname.clone());
        let alias = given.unwrap_or_else(|| r.relname.clone());
        let names = COLUMNS.iter().map(|c| c.0.into()).collect();
        let names = self.alias_names(names, r.alias.as_ref(), "table")?;
        let (mut row, mut cols) = (Vec::new(), Vec::new());
        for (name, (of, ty)) in names.into_iter().zip(COLUMNS) {
            let text = format!("pscale_{of}('{id}'::pg_catalog.regclass)");
            let mut e: Expr = self.expr(&check::stored(&text, of)?)?;
            super::slots::strip_slots(&mut e);
            row.push(e);
            let (id, ty) = (self.new_col(&alias, &name), SqlType::new(ty));
            cols.push(ScopeCol { name, id, ty });
        }
        let rel = Rel::Values {
            rows: vec![row],
            cols: cols.iter().map(|c| (c.id, c.ty)).collect(),
        };
        let kind = super::locks::Kind::Sequence(r.relname.clone());
        self.entry(Some(&alias), kind);
        let item = Item {
            name: Some(alias),
            table: Some(r.relname.clone()),
            schema: r.alias.is_none().then(|| schema.clone()),
            table_schema: Some(schema),
            cols,
            rel_visible: true,
            scalar: false,
            cols_visible: true,
            join: false,
            whole: super::Whole::default(),
        };
        Ok((rel, vec![item]))
    }
}
