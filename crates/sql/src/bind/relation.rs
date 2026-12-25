//! Tables and views by name.

use std::sync::Arc;

use super::locks::Level;
use super::stored::own_columns;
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

/// How much a view within another counts of [`MAX_DEPTH`](super::MAX_DEPTH), by the stack that it
/// takes.
const A_VIEW: u32 = 32;

/// How many times views may be read for one statement: two that read one twice each, and so on, are
/// soon more than there is room for.
const MOST: usize = 10_000;

/// Whether `s` is a relation's number, or none, and no name (`parseNumericOid`).
pub(super) fn is_number(s: &str) -> bool {
    s == "-" || s.parse::<u32>().is_ok()
}

impl Binder<'_> {
    /// Resolves the name of a table to write to, or of one that only a table can be.
    pub fn table(&mut self, schema: &str, name: &str, location: i32) -> SqlResult<Arc<TableDef>> {
        match self.relation(schema, name, location)? {
            Relation::Table(t) => Ok(t),
            Relation::View(_) => Err(SqlError::unsupported("writing to a view")),
        }
    }

    /// Resolves a name through `search_path`, raising Postgres's `42P01`.
    pub(super) fn relation(
        &mut self,
        schema: &str,
        name: &str,
        location: i32,
    ) -> SqlResult<Relation> {
        if let Some(found) = self.stood_for(schema, name) {
            return Ok(found);
        }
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
        if let Some(found) = &found {
            self.note(schema, name, found);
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
    /// statement around it, and that its names are looked up as when it was made. Also returns what
    /// its locks see.
    pub(super) fn view(
        &mut self,
        view: &Arc<ViewDef>,
    ) -> SqlResult<(Rel, Vec<OutputColumn>, Level)> {
        let settings = Settings {
            search_path: view.search_path.clone(),
            standard_conforming_strings: true,
        };
        if self.within.contains(&view.id) {
            let e = format!(
                "infinite recursion detected in rules for relation \"{}\"",
                view.name
            );
            return Err(SqlError::new(SqlState::INVALID_OBJECT_DEFINITION, e));
        }
        if self.views.len() >= MOST {
            let e = "a statement reads too many views";
            return Err(SqlError::new(SqlState::PROGRAM_LIMIT_EXCEEDED, e));
        }
        self.deeper(A_VIEW, |b| b.view_within(view, &settings))
    }

    fn view_within(
        &mut self,
        view: &Arc<ViewDef>,
        settings: &Settings,
    ) -> SqlResult<(Rel, Vec<OutputColumn>, Level)> {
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
        let mut b = Binder::new(self.catalog, settings, &view.query);
        b.no_params = true;
        b.next_col = self.next_col;
        b.depth = self.depth;
        b.names = std::mem::take(&mut self.names);
        b.views = std::mem::take(&mut self.views);
        b.within = std::mem::take(&mut self.within);
        b.within.push(view.id);
        b.stored = Some(Arc::clone(view));
        b.scope().level.locked = self.scope().level.locked;
        let bound = b
            .select_stmt(query, false)
            .and_then(|(mut rel, mut output)| {
                if !view.columns.is_empty() {
                    output = own_columns(view, output)?;
                }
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
        self.within = std::mem::take(&mut b.within);
        self.within.pop();
        let bound = bound.map_err(unplaced)?;
        if let Some(e) = b.pending.take() {
            self.pending.get_or_insert(unplaced(e));
        }
        let level = std::mem::take(&mut b.scope().level);
        Ok((bound.0, bound.1, level))
    }

    /// Puts the number of a table for each `regclass` that `e` gives by its name.
    fn name_tables(&mut self, e: &mut Expr) -> SqlResult<()> {
        if let Expr::Cast { arg, ty, .. } = e
            && ty.oid == REGCLASS
            && let Expr::Const {
                value: value @ Value::Str(_),
                ..
            } = &mut **arg
            && let Value::Str(s) = &*value
            // One of a view that this one reads has its number.
            && !is_number(s)
            && let Some(names) = qualified(s)
            && let [.., name] = &names[..]
        {
            let schema = names.iter().rev().nth(1).map_or("", String::as_str);
            let id = match self.stored_id(schema, name) {
                Some(id) => id,
                None => match self.relation(schema, name, -1)? {
                    Relation::Table(t) => t.id,
                    Relation::View(v) => v.id,
                },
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
