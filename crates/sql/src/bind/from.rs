//! `transformFromClause`: tables, joins and subqueries in `FROM`, and the names they bring.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{JoinExpr, JoinType, Node, RangeFunction, RangeSubselect, RangeVar};
use std::sync::Arc;

use super::{Binder, Clause, Item, ScopeCol, inner, string};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{ColId, Expr, JoinKind, Rel};
use crate::types::SqlType;

impl Binder<'_> {
    /// Binds the `FROM` list into one relation (comma items cross-joined) and adds its
    /// names to the current scope, once all items are bound, as Postgres makes them visible.
    pub(crate) fn bind_from(&mut self, from: &[Node]) -> SqlResult<Option<Rel>> {
        let mut rel: Option<Rel> = None;
        let mut items: Vec<Item> = Vec::new();
        for n in from {
            // A function in FROM is implicitly LATERAL: it sees the items before it.
            let lateral = matches!(inner(n), Some(N::RangeFunction(_)));
            let base = self.scope().items.len();
            if lateral {
                self.scope().items.extend(items.iter().cloned());
            }
            self.scope().hidden = items.iter().map(|i| (i.clone(), true)).collect();
            let bound = self.bind_from_item(n);
            self.scope().hidden.clear();
            self.scope().items.truncate(base);
            let (r, new) = bound?;
            for it in new.iter().filter(|i| i.rel_visible) {
                let clash = items
                    .iter()
                    .chain(&self.scope().items)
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
            Some(N::RangeFunction(f)) => self.range_function(f),
            Some(N::RangeTableSample(_)) => Err(SqlError::unsupported("TABLESAMPLE")),
            _ => Err(SqlError::unsupported("this FROM item")),
        }
    }

    pub(crate) fn range_var(&mut self, r: &RangeVar) -> SqlResult<(Rel, Vec<Item>)> {
        let table = self.table(&r.schemaname, &r.relname, r.location)?;
        let alias = r
            .alias
            .as_ref()
            .map_or(r.relname.clone(), |a| a.aliasname.clone());
        let shown = table.columns.iter().filter(|c| !c.is_hidden());
        let names = self.alias_names(
            shown.map(|c| c.name.clone()).collect(),
            r.alias.as_ref(),
            "table",
        )?;
        let mut cols = Vec::with_capacity(names.len());
        let mut ids = Vec::with_capacity(table.columns.len());
        for (name, c) in names.into_iter().zip(&table.columns) {
            let id = self.new_col(&alias, &name);
            ids.push(id);
            cols.push(ScopeCol { name, id, ty: c.ty });
        }
        // The hidden column is the last.
        if ids.len() < table.columns.len() {
            ids.push(self.new_col(&alias, ""));
        }
        let item = Item {
            name: Some(alias),
            table: Some(table.name.clone()),
            schema: r.alias.is_none().then(|| table.schema.clone()),
            table_schema: Some(table.schema.clone()),
            cols,
            rel_visible: true,
            cols_visible: true,
            join: false,
        };
        Ok((Rel::Scan { table, cols: ids }, vec![item]))
    }

    /// `transformRangeFunction` for one function returning a scalar: the call is bound and
    /// resolved and its column named as Postgres names it, so the rest of the statement is
    /// analysed, then the item is refused once analysis ends.
    fn range_function(&mut self, f: &RangeFunction) -> SqlResult<(Rel, Vec<Item>)> {
        let refuse = || SqlError::unsupported("functions in FROM");
        if f.is_rowsfrom || f.functions.len() != 1 || !f.coldeflist.is_empty() {
            return Err(refuse());
        }
        let call = match inner(&f.functions[0]) {
            Some(N::List(l)) => match l.items.first().and_then(inner) {
                Some(N::FuncCall(c)) => c,
                _ => return Err(refuse()),
            },
            _ => return Err(refuse()),
        };
        if call.over.is_some() || call.agg_star || call.agg_distinct || !call.agg_order.is_empty() {
            return Err(refuse());
        }
        let name = super::last_name(&call.funcname).to_string();
        let (args, names) = self.call_args(&call.args)?;
        let inputs: Vec<u32> = args.iter().map(|e| e.ty().oid).collect();
        let (p, _) = crate::resolve::named_func(&name, &inputs, &names).map_err(|mut e| {
            e.position = crate::error::char_position(self.sql, call.location);
            e
        })?;
        let result =
            crate::resolve::resolve_polymorphic(p.result, &inputs, &p.args_of(inputs.len()))?;
        let scalar = crate::pgcat::pg()
            .types
            .get(&result)
            .is_some_and(|t| t.kind != b'c' && t.kind != b'p');
        if !scalar {
            return Err(refuse());
        }
        let item_name = f
            .alias
            .as_ref()
            .map_or(name.clone(), |a| a.aliasname.clone());
        let mut base: Vec<Arc<str>> = vec![item_name.as_str().into()];
        let mut types = vec![SqlType::new(result)];
        if f.ordinality {
            base.push("ordinality".into());
            types.push(SqlType::new(crate::types::INT8));
        }
        let names = self.alias_names(base, f.alias.as_ref(), "table")?;
        let mut cols = Vec::with_capacity(names.len());
        let mut out = Vec::with_capacity(names.len());
        for (name, ty) in names.into_iter().zip(types) {
            let id = self.new_col(&item_name, &name);
            out.push((id, ty));
            cols.push(ScopeCol { name, id, ty });
        }
        self.refuse_later("functions in FROM");
        let item = Item {
            name: Some(item_name),
            table: None,
            schema: None,
            table_schema: None,
            cols,
            rel_visible: true,
            cols_visible: true,
            join: false,
        };
        Ok((
            Rel::Values {
                rows: Vec::new(),
                cols: out,
            },
            vec![item],
        ))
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
        let bound = self.select_stmt(sel, false);
        self.scopes.pop();
        self.clause = saved;
        let (rel, output) = bound?;
        let alias = s.alias.as_ref().map(|a| a.aliasname.clone());
        let names = self.alias_names(
            output.iter().map(|c| c.name.as_str().into()).collect(),
            s.alias.as_ref(),
            "table",
        )?;
        let rel_name = alias
            .clone()
            .unwrap_or_else(|| "unnamed_subquery".to_string());
        let cols = names
            .into_iter()
            .zip(&output)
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
        let rel = keep_only(rel, &output.iter().map(|c| c.id).collect::<Vec<_>>());
        let item = Item {
            rel_visible: alias.is_some(),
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
        // across an inner or left join; otherwise the left's names are known but unreachable.
        let rarg = j.rarg.as_deref().unwrap_or(&empty);
        let lateral = matches!(inner(rarg), Some(N::RangeFunction(_)));
        let (base, hidden, blocked) = {
            let sc = self.scope();
            (sc.items.len(), sc.hidden.len(), sc.blocked.len())
        };
        if lateral && matches!(kind, JoinKind::Inner | JoinKind::Left) {
            self.scope().items.extend(litems.iter().cloned());
        } else if lateral {
            self.scope().blocked.extend(litems.iter().cloned());
        } else {
            // Postgres's lateral_ok: only an INNER or LEFT join lets the right side reach left.
            let ok = matches!(kind, JoinKind::Inner | JoinKind::Left);
            self.scope()
                .hidden
                .extend(litems.iter().map(|i| (i.clone(), ok)));
        }
        let bound = self.bind_from_item(rarg);
        let sc = self.scope();
        sc.items.truncate(base);
        sc.hidden.truncate(hidden);
        sc.blocked.truncate(blocked);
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
                .filter(|l| rcols.iter().any(|r| r.name == l.name))
                .map(|l| l.name.to_string())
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
                cols_visible: false,
                join: true,
            });
        }
        items.push(Item {
            rel_visible: alias.is_some(),
            name: alias,
            table: None,
            schema: None,
            table_schema: None,
            cols,
            cols_visible: true,
            join: true,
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
