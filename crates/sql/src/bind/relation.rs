//! Tables and views by name.

use std::sync::Arc;

use super::{Binder, OutputColumn, Settings, dml};
use crate::catalog::{Catalog, TableDef, ViewDef};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{Expr, Rel, Value};
use crate::plan::generic::for_each_rel_expr;
use crate::qualified::qualified;
use crate::types::REGCLASS;

/// What a name in `FROM` stands for.
#[derive(Clone, Debug)]
pub enum Relation {
    /// A table.
    Table(Arc<TableDef>),
    /// A view.
    View(Arc<ViewDef>),
}

/// What `name` stands for, in `schema` or, if that is empty, where `settings` say to look.
pub fn relation(
    catalog: &dyn Catalog,
    settings: &Settings,
    schema: &str,
    name: &str,
) -> SqlResult<Relation> {
    Binder::new(catalog, settings, "").relation(schema, name, -1)
}

impl Binder<'_> {
    /// Resolves the name of a table to write to, or of one that only a table can be.
    pub fn table(&self, schema: &str, name: &str, location: i32) -> SqlResult<Arc<TableDef>> {
        match self.relation(schema, name, location)? {
            Relation::Table(t) => Ok(t),
            Relation::View(_) => Err(SqlError::unsupported("writing to a view")),
        }
    }

    /// Resolves a name through `search_path`, raising Postgres's `42P01`.
    pub(super) fn relation(&self, schema: &str, name: &str, location: i32) -> SqlResult<Relation> {
        let system = matches!(schema, "" | "pg_catalog" | "information_schema")
            && crate::pgcat::pg().system_relations.contains(name);
        let find = |s: &str| {
            let table = self.catalog.table(s, name).map(Relation::Table);
            table.or_else(|| self.catalog.view(s, name).map(Relation::View))
        };
        let found = if schema.is_empty() {
            // `pg_catalog` comes first where the path does not say when it does.
            let path = &self.settings.search_path;
            let first = system && !path.iter().any(|s| s == "pg_catalog");
            let first = first.then_some("pg_catalog");
            let mut path = first.into_iter().chain(path.iter().map(String::as_str));
            path.find_map(find)
        } else {
            // parserOpenTable looks the name up with missing_ok, so a missing schema reads as a
            // missing relation.
            find(schema)
        };
        if found.is_none() && system {
            return Err(SqlError::unsupported("system catalogs"));
        }
        if found.is_none() && self.sequence_named(schema, name).is_some() {
            let e = format!("cannot change sequence \"{name}\"");
            return Err(SqlError::new(SqlState::WRONG_OBJECT_TYPE, e));
        }
        found.ok_or_else(|| {
            let shown = if schema.is_empty() {
                name.to_string()
            } else {
                format!("{schema}.{name}")
            };
            let message = format!("relation \"{shown}\" does not exist");
            let e = self.err_at(SqlState::UNDEFINED_TABLE, message, location);
            match schema.is_empty() && self.is_later(name) {
                true => e
                    .with_detail(format!(
                        "There is a WITH item named \"{name}\", but it cannot be referenced from this part of the query."
                    ))
                    .with_hint("Use WITH RECURSIVE, or re-order the WITH items to remove forward references."),
                false => e,
            }
        })
    }

    /// Binds the query of `view` as if it stood in `FROM`, but that it sees nothing of the
    /// statement around it, and that its names are looked up as when it was made.
    pub(super) fn view(&mut self, view: &Arc<ViewDef>) -> SqlResult<(Rel, Vec<OutputColumn>)> {
        let settings = Settings {
            search_path: view.search_path.clone(),
            standard_conforming_strings: true,
        };
        // The text of a view has no place in that of the statement.
        let unplaced = |mut e: SqlError| {
            e.position = None;
            e
        };
        let parsed = crate::parse::parse(&view.query, true).map_err(unplaced)?;
        let query = parsed.first().and_then(|s| s.stmt.as_deref());
        let Some(super::N::SelectStmt(query)) = query.and_then(super::inner) else {
            return Err(SqlError::unsupported("a view of no query"));
        };
        let mut b = Binder::new(self.catalog, &settings, &view.query);
        b.no_params = true;
        b.next_col = self.next_col;
        b.depth = self.depth;
        b.names = std::mem::take(&mut self.names);
        b.views = std::mem::take(&mut self.views);
        let bound = b.select_stmt(query, false).and_then(|(mut rel, output)| {
            // Its literals are the same in every statement that names it, and those that name a
            // table were read when it was made.
            let mut wrong = None;
            for_each_rel_expr(&mut rel, &mut |e| {
                dml::strip_all_slots(e);
                wrong = b.name_tables(e).err().or(wrong.take());
            });
            wrong.map_or(Ok((rel, output)), Err)
        });
        self.next_col = b.next_col;
        self.ranks |= b.ranks;
        self.names = std::mem::take(&mut b.names);
        self.views = std::mem::take(&mut b.views);
        self.views.push(Arc::clone(view));
        let bound = bound.map_err(unplaced)?;
        if let Some(e) = b.pending {
            self.pending.get_or_insert(unplaced(e));
        }
        Ok(bound)
    }

    /// Puts the number of a table for each `regclass` that `e` gives by its name.
    fn name_tables(&self, e: &mut Expr) -> SqlResult<()> {
        if let Expr::Cast { arg, ty, .. } = e
            && ty.oid == REGCLASS
            && let Expr::Const {
                value: value @ Value::Str(_),
                ..
            } = &mut **arg
            && let Value::Str(s) = &*value
            // One of a view that this one reads has its number.
            && !s.bytes().all(|b| b.is_ascii_digit())
            && let Some(names) = qualified(s)
            && let [.., name] = &names[..]
        {
            let schema = names.iter().rev().nth(1).map_or("", String::as_str);
            let id = match self.relation(schema, name, -1)? {
                Relation::Table(t) => t.id,
                Relation::View(v) => v.id,
            };
            *value = Value::Str(id.to_string());
        }
        for c in e.children_mut() {
            self.name_tables(c)?;
        }
        if let Expr::Subquery { rel, .. } = e {
            let mut wrong = None;
            for_each_rel_expr(rel, &mut |e| {
                wrong = self.name_tables(e).err().or(wrong.take());
            });
            return wrong.map_or(Ok(()), Err);
        }
        Ok(())
    }
}
