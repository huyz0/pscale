//! `transformFromClause`: tables, joins and subqueries in `FROM`, and the names they bring.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{JoinExpr, JoinType, Node, RangeSubselect, RangeVar};

use super::{Binder, Clause, Item, ScopeCol, inner, string};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{ColId, Expr, JoinKind, Rel};

impl Binder<'_> {
    /// Binds the `FROM` list into one relation (comma items cross-joined) and adds its
    /// names to the current scope, once all items are bound, as Postgres makes them visible.
    pub(crate) fn bind_from(&mut self, from: &[Node]) -> SqlResult<Option<Rel>> {
        let mut rel: Option<Rel> = None;
        let mut items: Vec<Item> = Vec::new();
        for n in from {
            let (r, new) = self.bind_from_item(n)?;
            for it in new.iter().filter(|i| i.rel_visible) {
                let clash = items
                    .iter()
                    .chain(&self.scope().items)
                    .any(|o| o.rel_visible && o.name == it.name);
                if clash {
                    let name = it.name.clone().unwrap_or_default();
                    return Err(self.err_at(
                        SqlState::DUPLICATE_ALIAS,
                        format!("table name \"{name}\" specified more than once"),
                        super::location(n),
                    ));
                }
            }
            items.extend(new);
            rel = Some(match rel {
                None => r,
                Some(l) => Rel::Join {
                    kind: JoinKind::Inner,
                    left: Box::new(l),
                    right: Box::new(r),
                    on: None,
                },
            });
        }
        self.scope().items.extend(items);
        Ok(rel)
    }

    fn bind_from_item(&mut self, n: &Node) -> SqlResult<(Rel, Vec<Item>)> {
        match inner(n) {
            Some(N::RangeVar(r)) => self.range_var(r),
            Some(N::JoinExpr(j)) => self.join(j),
            Some(N::RangeSubselect(s)) => self.range_subselect(s),
            Some(N::RangeFunction(_)) => Err(SqlError::unsupported("functions in FROM")),
            Some(N::RangeTableSample(_)) => Err(SqlError::unsupported("TABLESAMPLE")),
            _ => Err(SqlError::unsupported("this FROM item")),
        }
    }

    /// Column names after an alias's column list, with Postgres's error when it has too many.
    fn alias_names(
        &self,
        base: Vec<String>,
        alias: Option<&pg_query::protobuf::Alias>,
        what: &str,
        location: i32,
    ) -> SqlResult<Vec<String>> {
        let Some(a) = alias else { return Ok(base) };
        let given: Vec<&str> = a.colnames.iter().filter_map(string).collect();
        if given.len() > base.len() {
            return Err(self.err_at(
                SqlState::INVALID_COLUMN_REFERENCE,
                format!(
                    "{what} \"{}\" has {} columns available but {} columns specified",
                    a.aliasname,
                    base.len(),
                    given.len()
                ),
                location,
            ));
        }
        Ok(base
            .into_iter()
            .enumerate()
            .map(|(i, n)| given.get(i).map_or(n, |g| (*g).to_string()))
            .collect())
    }

    pub(crate) fn range_var(&mut self, r: &RangeVar) -> SqlResult<(Rel, Vec<Item>)> {
        let table = self.table(&r.schemaname, &r.relname, r.location)?;
        let alias = r
            .alias
            .as_ref()
            .map_or(r.relname.clone(), |a| a.aliasname.clone());
        let names = self.alias_names(
            table.columns.iter().map(|c| c.name.clone()).collect(),
            r.alias.as_ref(),
            "table",
            r.location,
        )?;
        let mut cols = Vec::with_capacity(names.len());
        let mut ids = Vec::with_capacity(names.len());
        for (name, c) in names.into_iter().zip(&table.columns) {
            let id = self.new_col(&alias, &name);
            ids.push(id);
            cols.push(ScopeCol { name, id, ty: c.ty });
        }
        let item = Item {
            name: Some(alias),
            table: Some(table.name.clone()),
            cols,
            rel_visible: true,
            cols_visible: true,
        };
        Ok((Rel::Scan { table, cols: ids }, vec![item]))
    }

    fn range_subselect(&mut self, s: &RangeSubselect) -> SqlResult<(Rel, Vec<Item>)> {
        if s.lateral {
            return Err(SqlError::unsupported("LATERAL"));
        }
        let Some(N::SelectStmt(sel)) = s.subquery.as_deref().and_then(inner) else {
            return Err(SqlError::new(SqlState::SYNTAX_ERROR, "subquery expected"));
        };
        let saved = self.clause;
        self.clause = Clause::Other;
        self.scopes.push(super::Scope::default());
        let bound = self.select_stmt(sel, None);
        self.scopes.pop();
        self.clause = saved;
        let (rel, output) = bound?;
        let alias = s.alias.as_ref().map(|a| a.aliasname.clone());
        let names = self.alias_names(
            output.iter().map(|c| c.name.clone()).collect(),
            s.alias.as_ref(),
            "table",
            -1,
        )?;
        let rel_name = alias
            .clone()
            .unwrap_or_else(|| "unnamed_subquery".to_string());
        let cols = names
            .into_iter()
            .zip(&output)
            .map(|(name, c)| {
                self.names[c.id as usize] = (rel_name.clone(), name.clone());
                ScopeCol {
                    name,
                    id: c.id,
                    ty: c.ty,
                }
            })
            .collect();
        // The subquery's relation outputs exactly its visible columns.
        let rel = keep_only(rel, &output.iter().map(|c| c.id).collect::<Vec<_>>());
        let item = Item {
            rel_visible: alias.is_some(),
            name: alias,
            table: None,
            cols,
            cols_visible: true,
        };
        Ok((rel, vec![item]))
    }

    fn join(&mut self, j: &JoinExpr) -> SqlResult<(Rel, Vec<Item>)> {
        let empty = Node::default();
        let (left, mut litems) = self.bind_from_item(j.larg.as_deref().unwrap_or(&empty))?;
        let (right, mut ritems) = self.bind_from_item(j.rarg.as_deref().unwrap_or(&empty))?;
        let kind = match JoinType::try_from(j.jointype) {
            Ok(JoinType::JoinInner) => JoinKind::Inner,
            Ok(JoinType::JoinLeft) => JoinKind::Left,
            Ok(JoinType::JoinRight) => JoinKind::Right,
            Ok(JoinType::JoinFull) => JoinKind::Full,
            _ => return Err(SqlError::unsupported("this join type")),
        };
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
                .filter(|l| rcols.iter().any(|r| r.name == l.name))
                .map(|l| l.name.clone())
                .collect();
        }
        let mut on: Option<Expr> = None;
        let mut cols: Vec<ScopeCol> = Vec::new();
        let mut merged: Vec<(ColId, Expr)> = Vec::new();
        if j.is_natural || !j.using_clause.is_empty() {
            if kind == JoinKind::Full && !using.is_empty() {
                return Err(SqlError::unsupported("FULL JOIN with USING or NATURAL"));
            }
            let mut conds = Vec::new();
            for (i, name) in using.iter().enumerate() {
                if using[..i].contains(name) {
                    return Err(SqlError::new(
                        SqlState::DUPLICATE_COLUMN,
                        format!("column name \"{name}\" appears more than once in USING clause"),
                    ));
                }
                let find = |cs: &[ScopeCol], side: &str| -> SqlResult<ScopeCol> {
                    let mut m = cs.iter().filter(|c| &c.name == name);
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
                let l = find(&lcols, "left")?;
                let r = find(&rcols, "right")?;
                let le = Expr::Col { id: l.id, ty: l.ty };
                let re = Expr::Col { id: r.id, ty: r.ty };
                // buildMergedJoinVar: the merged column has the common type and modifier, and
                // the side it shows is coerced to it when either differs.
                let ty = self.common_type(&[le.clone(), re.clone()], "JOIN/USING", -1)?;
                conds.push(self.make_op("=", Some(le), re, -1)?);
                let mut shown = if kind == JoinKind::Right { r } else { l };
                if shown.ty != ty {
                    let from = Expr::Col {
                        id: shown.id,
                        ty: shown.ty,
                    };
                    let e = self.coerce_implicit(from, ty, -1)?;
                    let id = self.new_col("", &shown.name);
                    merged.push((id, e));
                    shown = ScopeCol {
                        name: shown.name,
                        id,
                        ty,
                    };
                }
                cols.push(shown);
            }
            on = match conds.len() {
                0 => None,
                1 => conds.pop(),
                _ => Some(Expr::And(conds)),
            };
            cols.extend(lcols.into_iter().filter(|c| !using.contains(&c.name)));
            cols.extend(rcols.into_iter().filter(|c| !using.contains(&c.name)));
        } else {
            if let Some(q) = j.quals.as_deref() {
                // ON sees the two sides only (and outer query levels).
                let mut scope_items: Vec<Item> = litems.clone();
                scope_items.extend(ritems.iter().cloned());
                let saved_items = std::mem::replace(&mut self.scope().items, scope_items);
                let saved = self.clause;
                self.clause = Clause::JoinOn;
                let r = self
                    .expr(q)
                    .and_then(|e| self.coerce_boolean(e, "JOIN/ON", super::location(q)));
                self.clause = saved;
                self.scope().items = saved_items;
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
            "join",
            -1,
        )?;
        for (c, n) in cols.iter_mut().zip(names) {
            c.name = n;
        }
        let mut items = litems;
        items.extend(ritems);
        items.push(Item {
            rel_visible: alias.is_some(),
            name: alias,
            table: None,
            cols,
            cols_visible: true,
        });
        let mut rel = Rel::Join {
            kind,
            left: Box::new(left),
            right: Box::new(right),
            on,
        };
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
