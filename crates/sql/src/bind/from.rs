//! `transformFromClause`: tables, joins and subqueries in `FROM`, and the names they bring.

use std::sync::Arc;

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{Alias, Node, RangeSubselect, RangeVar};

use super::locks::Kind;
use super::relation::Relation;
use super::{Binder, Clause, Item, OutputColumn, ScopeCol, inner};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{ColId, Expr, JoinKind, Rel};

impl Binder<'_> {
    /// Binds the `FROM` list into one relation (comma items cross-joined) and adds its
    /// names to the current scope, once all items are bound, as Postgres makes them visible.
    pub(crate) fn bind_from(&mut self, from: &[Node]) -> SqlResult<Option<Rel>> {
        let mut rel: Option<Rel> = None;
        let mut items: Vec<Item> = Vec::new();
        // No item reads the table that a statement writes, in no form.
        self.scope().target = std::mem::take(&mut self.scope().items);
        for n in from {
            // Functions in it read them all the same (`range_function`).
            let scope = self.scope();
            let written = scope.target.iter().map(|i| (i.clone(), false));
            scope.hidden = written
                .chain(items.iter().map(|i| (i.clone(), true)))
                .collect();
            let bound = self.bind_from_item(n);
            self.scope().hidden.clear();
            let (r, new) = bound?;
            for it in new.iter().filter(|i| i.rel_visible) {
                let clash = items
                    .iter()
                    .chain(&self.scope().target)
                    .any(|o| o.rel_visible && o.name == it.name);
                if clash {
                    let name = it.name.clone().unwrap_or_default();
                    // checkNameSpaceConflicts reports no position.
                    return Err(SqlError::new(
                        SqlState::DUPLICATE_ALIAS,
                        format!("table name \"{name}\" specified more than once"),
                    ));
                }
            }
            items.extend(new);
            rel = Some(match rel {
                None => r,
                Some(l) => super::lateral::beside(JoinKind::Inner, l, r, None)?,
            });
        }
        let written = std::mem::take(&mut self.scope().target);
        self.scope().items = written.into_iter().chain(items).collect();
        Ok(rel)
    }

    pub(super) fn bind_from_item(&mut self, n: &Node) -> SqlResult<(Rel, Vec<Item>)> {
        match inner(n) {
            Some(N::RangeVar(r)) => self.range_var(r),
            Some(N::JoinExpr(j)) => self.join(j),
            Some(N::RangeSubselect(s)) => self.range_subselect(s),
            Some(N::RangeFunction(f)) => self.range_function(f),
            Some(N::RangeTableSample(_)) => Err(SqlError::unsupported("TABLESAMPLE")),
            _ => Err(SqlError::unsupported("this FROM item")),
        }
    }

    pub(crate) fn range_var(&mut self, r: &RangeVar) -> SqlResult<(Rel, Vec<Item>)> {
        if let Some((rel, items)) = self.with_reference(r)? {
            if let [item] = &items[..] {
                self.draw_derived(r.alias.as_ref(), item, Some(&r.relname));
            }
            return Ok((rel, items));
        }
        if let Some(found) = self.sequence_named(&r.schemaname, &r.relname) {
            let id = found.0;
            let (rel, items) = self.sequence_item(r, found)?;
            if let [item] = &items[..] {
                self.draw_named(r, id, item);
            }
            return Ok((rel, items));
        }
        let relation = self.relation(&r.schemaname, &r.relname, r.location)?;
        let alias = r
            .alias
            .as_ref()
            .map_or(r.relname.clone(), |a| a.aliasname.clone());
        let table = match relation {
            Relation::Table(table) => super::relation::named(table, r),
            Relation::View(view) if self.calls.is_some() && self.scopes.len() == 1 => {
                self.view_as_table(&view)?
            }
            Relation::View(view) => {
                let (mut rel, output, level) = self.view(&view)?;
                if level.locked && level.apart {
                    rel = super::lateral::kept_apart(rel);
                }
                let now = self.view_now(&view, &output);
                let named = Some(alias);
                let kind = |ids| Kind::Subquery(ids, Box::new(level.of_view()));
                let (rel, mut items) = self.derived(rel, &output, r.alias.as_ref(), named, kind)?;
                for item in &mut items {
                    // Those that a stored query does not know of.
                    item.cols.retain(|c| !c.name.is_empty());
                    item.table = Some(view.name.clone());
                    item.whole.of = super::Of::View(Arc::clone(&view));
                    item.whole.now = now.clone();
                    item.schema = r.alias.is_none().then(|| view.schema.clone());
                    item.table_schema = Some(view.schema.clone());
                    self.draw_named(r, view.id, item);
                }
                return Ok((rel, items));
            }
        };
        let gone = self.gone(&r.schemaname, &r.relname, &table);
        let shown = |i: usize| !table.columns[i].is_hidden() || gone.contains(&i);
        let columns = || (0..table.columns.len()).filter(|i| shown(*i));
        let names = self.alias_names(
            columns().map(|i| table.columns[i].name.clone()).collect(),
            r.alias.as_ref(),
            "table",
        )?;
        let mut cols = Vec::with_capacity(names.len());
        let mut ids = Vec::with_capacity(table.columns.len());
        let mut names = names.into_iter();
        for (i, c) in table.columns.iter().enumerate() {
            let name = shown(i).then(|| names.next()).flatten();
            let id = self.new_col(&alias, name.as_deref().unwrap_or_default());
            ids.push(id);
            cols.extend(name.map(|name| ScopeCol { name, id, ty: c.ty }));
        }
        let kind = match table.schema.as_str() {
            "pg_catalog" | "information_schema" => Kind::System,
            _ => Kind::Table(table.clone(), ids.clone()),
        };
        self.entry(Some(&alias), kind);
        self.note_table(&table, &ids);
        self.draw_table(r, &table, &ids, shown);
        let item = Item {
            name: Some(alias),
            table: Some(table.name.clone()),
            schema: r.alias.is_none().then(|| table.schema.clone()),
            table_schema: Some(table.schema.clone()),
            cols,
            rel_visible: true,
            scalar: false,
            cols_visible: true,
            join: false,
            whole: super::Whole {
                of: super::Of::Table(Arc::clone(&table)),
                mark: { table.columns.iter() }
                    .position(|c| c.is_row_id())
                    .map(|i| ids[i]),
                nullable: false,
                now: self.table_now(&table, &ids),
            },
        };
        Ok((Rel::Scan { table, cols: ids }, vec![item]))
    }

    fn range_subselect(&mut self, s: &RangeSubselect) -> SqlResult<(Rel, Vec<Item>)> {
        if s.lateral {
            return self.reaching(|b| {
                let all = b.scope().hidden.clone();
                b.scope().hidden.retain(|(_, reached)| !reached);
                let bound = b.subselect(s);
                b.scope().hidden = all;
                b.draw_lateral();
                bound
            });
        }
        self.subselect(s)
    }

    fn subselect(&mut self, s: &RangeSubselect) -> SqlResult<(Rel, Vec<Item>)> {
        let Some(N::SelectStmt(sel)) = s.subquery.as_deref().and_then(inner) else {
            return Err(SqlError::new(SqlState::SYNTAX_ERROR, "subquery expected"));
        };
        let saved = self.clause;
        self.clause = Clause::Other;
        let mut scope = super::Scope::default();
        scope.level.locked = self.scope().level.locked;
        self.scopes.push(scope);
        let bound = self.select_stmt(sel, false);
        let level = self.scopes.pop().unwrap_or_default().level;
        self.clause = saved;
        let (mut rel, output) = bound?;
        if level.locked && level.apart {
            rel = super::lateral::kept_apart(rel);
        }
        let alias = s.alias.as_ref().map(|a| a.aliasname.clone());
        let kind = |ids| Kind::Subquery(ids, Box::new(level));
        let (rel, items) = self.derived(rel, &output, s.alias.as_ref(), alias, kind)?;
        if let [item] = &items[..] {
            self.draw_derived(s.alias.as_ref(), item, None);
        }
        Ok((rel, items))
    }

    /// The item that a subquery or a view is, which is reached as `alias`; `kind` tells the locks
    /// what it is.
    fn derived(
        &mut self,
        rel: Rel,
        output: &[OutputColumn],
        columns: Option<&Alias>,
        alias: Option<String>,
        kind: impl FnOnce(Vec<ColId>) -> Kind,
    ) -> SqlResult<(Rel, Vec<Item>)> {
        let names = self.alias_names(
            output.iter().map(|c| c.name.as_str().into()).collect(),
            columns,
            "table",
        )?;
        let rel_name = alias
            .clone()
            .unwrap_or_else(|| "unnamed_subquery".to_string());
        let cols = names
            .into_iter()
            .zip(output)
            .map(|(name, c)| {
                self.names.set(c.id, &rel_name, &name);
                ScopeCol {
                    name,
                    id: c.id,
                    ty: c.ty,
                }
            })
            .collect();
        // The subquery's relation outputs exactly its visible columns.
        let ids: Vec<ColId> = output.iter().map(|c| c.id).collect();
        let rel = keep_only(rel, &ids);
        self.entry(alias.as_deref(), kind(ids));
        let item = Item {
            rel_visible: alias.is_some(),
            scalar: false,
            name: alias,
            table: None,
            schema: None,
            table_schema: None,
            cols,
            cols_visible: true,
            join: false,
            whole: super::Whole::default(),
        };
        Ok((rel, vec![item]))
    }
}

/// A relation reduced to the given output columns, in that order.
pub(crate) fn keep_only(rel: Rel, ids: &[u32]) -> Rel {
    let out = rel.output();
    if out.iter().map(|(id, _)| *id).eq(ids.iter().copied()) {
        return rel;
    }
    let exprs = ids
        .iter()
        .map(|id| {
            let ty = out.iter().find(|(i, _)| i == id).map_or(
                crate::types::SqlType::new(crate::types::UNKNOWN),
                |(_, t)| *t,
            );
            (*id, Expr::Col { id: *id, ty })
        })
        .collect();
    Rel::Project {
        input: Box::new(rel),
        exprs,
    }
}
