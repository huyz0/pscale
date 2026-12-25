//! `transformFromClause`: tables, joins and subqueries in `FROM`, and the names they bring.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{Alias, JoinExpr, JoinType, Node, RangeSubselect, RangeVar};

use super::locks::Kind;
use super::relation::Relation;
use super::{Binder, Clause, Item, OutputColumn, ScopeCol, inner, string};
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

    fn bind_from_item(&mut self, n: &Node) -> SqlResult<(Rel, Vec<Item>)> {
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
            Relation::Table(table) => table,
            Relation::View(view) => {
                let (mut rel, mut output, level) = self.view(&view)?;
                if level.locked && level.apart {
                    rel = super::lateral::kept_apart(rel);
                }
                // Those that a stored query does not know of.
                output.retain(|c| !c.name.is_empty());
                let named = Some(alias);
                let kind = |ids| Kind::Subquery(ids, Box::new(level.of_view()));
                let (rel, mut items) = self.derived(rel, &output, r.alias.as_ref(), named, kind)?;
                for item in &mut items {
                    item.table = Some(view.name.clone());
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
        };
        Ok((rel, vec![item]))
    }

    fn join(&mut self, j: &JoinExpr) -> SqlResult<(Rel, Vec<Item>)> {
        let empty = Node::default();
        let (left, mut litems) = self.bind_from_item(j.larg.as_deref().unwrap_or(&empty))?;
        let kind = match JoinType::try_from(j.jointype) {
            Ok(JoinType::JoinInner) => JoinKind::Inner,
            Ok(JoinType::JoinLeft) => JoinKind::Left,
            Ok(JoinType::JoinRight) => JoinKind::Right,
            Ok(JoinType::JoinFull) => JoinKind::Full,
            _ => return Err(SqlError::unsupported("this join type")),
        };
        // The right side sees the left only as a function's LATERAL reference, and then only
        // across an inner or left join (Postgres's lateral_ok).
        let rarg = j.rarg.as_deref().unwrap_or(&empty);
        let ok = matches!(kind, JoinKind::Inner | JoinKind::Left);
        let hidden = self.scope().hidden.len();
        let seen = litems.iter().map(|i| (i.clone(), ok));
        self.scope().hidden.extend(seen);
        let bound = self.bind_from_item(rarg);
        self.scope().hidden.truncate(hidden);
        let (right, mut ritems) = bound?;
        for it in ritems.iter().filter(|i| i.rel_visible) {
            if litems.iter().any(|o| o.rel_visible && o.name == it.name) {
                let name = it.name.clone().unwrap_or_default();
                return Err(SqlError::new(
                    SqlState::DUPLICATE_ALIAS,
                    format!("table name \"{name}\" specified more than once"),
                ));
            }
        }
        let lcols: Vec<ScopeCol> = visible_cols(&litems);
        let rcols: Vec<ScopeCol> = visible_cols(&ritems);
        let mut using: Vec<String> = j
            .using_clause
            .iter()
            .filter_map(string)
            .map(str::to_string)
            .collect();
        if j.is_natural {
            using = lcols
                .iter()
                .filter(|l| !l.name.is_empty() && rcols.iter().any(|r| r.name == l.name))
                .map(|l| l.name.to_string())
                .collect();
        }
        let mut on: Option<Expr> = None;
        let mut cols: Vec<ScopeCol> = Vec::new();
        let mut merged: Vec<(ColId, Expr)> = Vec::new();
        let mut drawn = Vec::new();
        if j.is_natural || !j.using_clause.is_empty() {
            if kind == JoinKind::Full && !using.is_empty() {
                return Err(SqlError::unsupported("FULL JOIN with USING or NATURAL"));
            }
            let mut conds = Vec::new();
            let mut pairs = Vec::with_capacity(using.len());
            for (i, name) in using.iter().enumerate() {
                if using[..i].contains(name) {
                    return Err(SqlError::new(
                        SqlState::DUPLICATE_COLUMN,
                        format!("column name \"{name}\" appears more than once in USING clause"),
                    ));
                }
                let find = |cs: &[ScopeCol], side: &str| -> SqlResult<ScopeCol> {
                    let mut m = cs.iter().filter(|c| *c.name == **name);
                    let first = m.next().cloned().ok_or_else(|| {
                        SqlError::new(
                            SqlState::UNDEFINED_COLUMN,
                            format!("column \"{name}\" specified in USING clause does not exist in {side} table"),
                        )
                    })?;
                    if m.next().is_some() {
                        return Err(SqlError::new(
                            SqlState::AMBIGUOUS_COLUMN,
                            format!(
                                "common column name \"{name}\" appears more than once in {side} table"
                            ),
                        ));
                    }
                    Ok(first)
                };
                pairs.push((find(&lcols, "left")?, find(&rcols, "right")?));
            }
            // transformJoinUsingClause finds every column, then builds every equality.
            for (l, r) in &pairs {
                self.note_column(l.id);
                self.note_column(r.id);
                let le = Expr::Col { id: l.id, ty: l.ty };
                let re = Expr::Col { id: r.id, ty: r.ty };
                conds.push(self.make_op("=", Some(le), re, -1)?);
            }
            // Then buildMergedJoinVar per column: the merged column has the common type and
            // modifier, and the side it shows is coerced to it when either differs.
            for (l, r) in pairs {
                let le = Expr::Col { id: l.id, ty: l.ty };
                let re = Expr::Col { id: r.id, ty: r.ty };
                let ty = self.common_type(&[le, re], &[], "JOIN/USING")?;
                // buildMergedJoinVar: a right join shows its right column; an inner join
                // prefers whichever side needs no coercion, the left when both do or neither.
                let (left, right) = (l.id, r.id);
                let mut shown = match kind {
                    JoinKind::Right => r,
                    JoinKind::Inner if l.ty != ty && r.ty == ty => r,
                    _ => l,
                };
                if let Some((id, e)) = self.merged_join_col(&shown, ty)? {
                    merged.push((id, e));
                    shown = ScopeCol {
                        name: shown.name,
                        id,
                        ty,
                    };
                }
                if self.drawing.is_some() {
                    drawn.push(super::drawn::Merged {
                        left,
                        right,
                        shown: shown.id,
                        name: shown.name.to_string(),
                    });
                }
                cols.push(shown);
            }
            on = match conds.len() {
                0 => None,
                1 => conds.pop(),
                _ => Some(Expr::And(conds)),
            };
            cols.extend(
                lcols
                    .into_iter()
                    .filter(|c| !using.iter().any(|u| **u == *c.name)),
            );
            cols.extend(
                rcols
                    .into_iter()
                    .filter(|c| !using.iter().any(|u| **u == *c.name)),
            );
        } else {
            if let Some(q) = j.quals.as_deref() {
                // ON sees the two sides only (and outer query levels).
                let mut scope_items: Vec<Item> = litems.clone();
                scope_items.extend(ritems.iter().cloned());
                let saved_items = std::mem::replace(&mut self.scope().items, scope_items);
                // transformJoinOnClause swaps the namespace: earlier FROM items are out of it.
                let saved_hidden = self.scope().hidden.clone();
                for h in &mut self.scope().hidden {
                    h.1 = false;
                }
                let saved = self.clause;
                self.clause = Clause::JoinOn;
                let r = self
                    .expr(q)
                    .and_then(|e| self.coerce_boolean(e, "JOIN/ON", super::location(q)));
                self.clause = saved;
                self.scope().items = saved_items;
                self.scope().hidden = saved_hidden;
                on = Some(r?);
            } else if kind != JoinKind::Inner {
                return Err(SqlError::new(
                    SqlState::SYNTAX_ERROR,
                    "join requires ON or USING",
                ));
            }
            cols.extend(lcols);
            cols.extend(rcols);
        }
        for it in litems.iter_mut().chain(ritems.iter_mut()) {
            it.cols_visible = false;
            if j.alias.is_some() {
                it.rel_visible = false;
            }
        }
        let alias = j.alias.as_ref().map(|a| a.aliasname.clone());
        let names = self.alias_names(
            cols.iter().map(|c| c.name.clone()).collect(),
            j.alias.as_ref(),
            "join expression",
        )?;
        for (c, n) in cols.iter_mut().zip(names) {
            c.name = n;
        }
        let mut items = litems;
        items.extend(ritems);
        // `USING (..) AS x` names the merged columns alone (join_using_alias); an alias of
        // the whole join hides it.
        if let Some(a) = j.join_using_alias.as_ref().filter(|_| j.alias.is_none()) {
            if items
                .iter()
                .any(|o| o.rel_visible && o.name.as_deref() == Some(a.aliasname.as_str()))
            {
                return Err(SqlError::new(
                    SqlState::DUPLICATE_ALIAS,
                    format!("table name \"{}\" specified more than once", a.aliasname),
                ));
            }
            items.push(Item {
                name: Some(a.aliasname.clone()),
                table: None,
                schema: None,
                table_schema: None,
                cols: cols[..using.len().min(cols.len())].to_vec(),
                rel_visible: true,
                scalar: false,
                cols_visible: false,
                join: true,
            });
        }
        items.push(Item {
            rel_visible: alias.is_some(),
            scalar: false,
            name: alias,
            table: None,
            schema: None,
            table_schema: None,
            cols,
            cols_visible: true,
            join: true,
        });
        let using = j.join_using_alias.as_ref();
        let name = (j.alias.as_ref().or(using)).map(|a| a.aliasname.as_str());
        self.entry(name, Kind::Join);
        self.draw_join(j, kind, drawn, on.as_ref());
        let mut rel = super::lateral::beside(kind, left, right, on)?;
        if !merged.is_empty() {
            let mut exprs: Vec<(ColId, Expr)> = rel
                .output()
                .into_iter()
                .map(|(id, ty)| (id, Expr::Col { id, ty }))
                .collect();
            exprs.extend(merged);
            rel = Rel::Project {
                input: Box::new(rel),
                exprs,
            };
        }
        Ok((rel, items))
    }
}

/// The columns an item list shows unqualified, in order.
fn visible_cols(items: &[Item]) -> Vec<ScopeCol> {
    items
        .iter()
        .filter(|i| i.cols_visible)
        .flat_map(|i| i.cols.iter().cloned())
        .collect()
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
