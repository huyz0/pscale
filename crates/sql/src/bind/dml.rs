//! `INSERT` (`transformInsertStmt`) and what the three DML statements share: the target
//! table, defaults and `RETURNING`.

use std::sync::Arc;

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{InsertStmt, Node, RangeVar};

use super::assign::{Target, after};
use super::relation::Relation;
use super::route::{Does, Route, Sets, permission};
use super::sequence::default_text;
use super::sets::unreachable_rows;
use super::slots::strip_slots;
use super::{Binder, Clause, Item, OutputColumn, ScopeCol, Statement, inner, location};
use crate::catalog::TableDef;
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{ColId, Expr, Rel, Value};

/// What a statement writes to, as it names it.
pub(super) struct Written {
    /// The table, or the view as one.
    pub(super) shown: Arc<TableDef>,
    /// Its columns.
    pub(super) ids: Vec<ColId>,
    pub(super) alias: String,
    pub(super) unaliased: bool,
    /// How a view's rows get to a table.
    pub(super) route: Option<Route>,
}

impl Written {
    /// It where names are looked up, its columns being `ids`.
    pub(super) fn item(&self, ids: &[ColId]) -> Item {
        Binder::table_item(&self.shown, ids, &self.alias, self.unaliased)
    }

    /// The table that the rows are in, and its columns.
    pub(super) fn table(&self) -> (&Arc<TableDef>, &[ColId]) {
        match &self.route {
            Some(route) => (&route.table, &route.ids),
            None => (&self.shown, &self.ids),
        }
    }
}

impl Binder<'_> {
    /// What a statement that `does` something writes to.
    pub(super) fn target(&mut self, r: Option<&RangeVar>, does: Does) -> SqlResult<Written> {
        let r = r.ok_or_else(|| SqlError::new(SqlState::SYNTAX_ERROR, "missing target table"))?;
        if !r.inh {
            return Err(SqlError::unsupported("ONLY"));
        }
        let relation = self.relation(&r.schemaname, &r.relname, r.location)?;
        let (shown, route) = match relation {
            Relation::Table(t) => {
                permission(&t)?;
                (t, None)
            }
            Relation::View(v) => {
                let shown = self.view_as_table(&v)?;
                let route = self.route(&v, &shown, does)?;
                (shown, Some(route))
            }
        };
        let alias = r
            .alias
            .as_ref()
            .map_or(r.relname.clone(), |a| a.aliasname.clone());
        let ids = self.row_of(&shown, &alias);
        Ok(Written {
            shown,
            ids,
            alias,
            unaliased: r.alias.is_none(),
            route,
        })
    }

    /// New columns for a row of `table`, which goes by `alias`.
    pub(super) fn row_of(&mut self, table: &TableDef, alias: &str) -> Vec<ColId> {
        let columns = table.columns.iter();
        columns.map(|c| self.new_col(alias, &c.name)).collect()
    }

    pub(crate) fn table_item(
        table: &TableDef,
        ids: &[ColId],
        alias: &str,
        unaliased: bool,
    ) -> Item {
        Item {
            name: Some(alias.to_string()),
            table: Some(table.name.clone()),
            schema: unaliased.then(|| table.schema.clone()),
            table_schema: Some(table.schema.clone()),
            cols: table
                .columns
                .iter()
                .zip(ids)
                .filter(|(c, _)| !c.is_hidden())
                .map(|(c, id)| ScopeCol {
                    name: c.name.clone(),
                    id: *id,
                    ty: c.ty,
                })
                .collect(),
            rel_visible: true,
            scalar: false,
            cols_visible: true,
            join: false,
        }
    }

    /// The default value of a column: its `DEFAULT` bound as an expression, or a typed NULL.
    pub(crate) fn default_value(&mut self, table: &TableDef, col: usize) -> SqlResult<Expr> {
        let c = &table.columns[col];
        let Some(sql) = default_text(c) else {
            return Ok(Expr::Const {
                value: Value::Null,
                ty: c.ty,
                slot: None,
            });
        };
        let target = super::check::stored(&sql, &c.name)?;
        // A default's literals are the catalog's, not the statement's: never cache slots.
        let saved_sql = self.sql;
        let e = self.expr(&target);
        self.sql = saved_sql;
        let mut e = e?;
        strip_slots(&mut e);
        let name = c.name.clone();
        let ty = c.ty;
        self.assign(e, ty, &name, -1)
    }

    /// `INSERT`.
    pub(crate) fn insert(&mut self, s: &InsertStmt) -> SqlResult<Statement> {
        self.scopes.push(super::Scope::default());
        self.with_clause(s.with_clause.as_ref())?;
        let to = self.target(s.relation.as_ref(), Does::Insert)?;
        if s.on_conflict_clause.is_some() && to.route.is_some() {
            return Err(SqlError::unsupported("ON CONFLICT through a view"));
        }
        // What is inserted cannot read the table, which errors may name.
        let item = to.item(&to.ids);
        self.scope().hidden.push((item, false));
        let table = &to.shown;
        // The column list.
        let mut columns: Vec<Target<'_>> = Vec::new();
        for n in &s.cols {
            let Some(N::ResTarget(r)) = inner(n) else {
                continue;
            };
            let Some(i) = table.columns.iter().position(|c| *c.name == *r.name) else {
                return Err(self.err_at(
                    SqlState::UNDEFINED_COLUMN,
                    format!(
                        "column \"{}\" of relation \"{}\" does not exist",
                        r.name, table.name
                    ),
                    r.location,
                ));
            };
            // A column is given once, or in parts.
            let part = &r.indirection[..];
            if (columns.iter()).any(|c| c.col == i && (part.is_empty() || c.part.is_empty())) {
                return Err(self.err_at(
                    SqlState::DUPLICATE_COLUMN,
                    format!("column \"{}\" specified more than once", r.name),
                    r.location,
                ));
            }
            columns.push(Target {
                col: i,
                at: r.location,
                part,
            });
        }
        let explicit = !columns.is_empty();
        if !explicit {
            let shown = |i: &usize| !table.columns[*i].is_hidden();
            columns = (0..table.columns.len())
                .filter(shown)
                .map(|col| Target {
                    col,
                    at: -1,
                    part: &[],
                })
                .collect();
        }
        // The source rows, each a list of expressions (with DEFAULT markers) or a query.
        let source_node = s.select_stmt.as_deref().and_then(inner);
        let rows: Option<Vec<Vec<Option<Expr>>>>;
        let mut query: Option<(Rel, Vec<OutputColumn>)> = None;
        match source_node {
            None => rows = Some(vec![vec![None; 0]]),
            Some(N::SelectStmt(sel))
                if !sel.values_lists.is_empty()
                    && sel.locking_clause.is_empty()
                    && sel.sort_clause.is_empty()
                    && sel.limit_count.is_none()
                    && sel.limit_offset.is_none()
                    && sel.with_clause.is_none() =>
            {
                self.clause = match sel.values_lists.len() {
                    1 => Clause::SingleValues,
                    _ => Clause::Values,
                };
                let mut out = Vec::with_capacity(sel.values_lists.len());
                let mut width = None;
                // As Postgres does it, a row at a time: its expressions, their number against the
                // first row's and the columns', then their types.
                for l in &sel.values_lists {
                    let Some(N::List(items)) = inner(l) else {
                        continue;
                    };
                    let items = &items.items;
                    let mut bound = Vec::with_capacity(items.len());
                    for i in items {
                        bound.push(match inner(i) {
                            Some(N::SetToDefault(_)) => None,
                            _ => Some(self.expr(i)?),
                        });
                    }
                    if *width.get_or_insert(items.len()) != items.len() {
                        return Err(self.err_at(
                            SqlState::SYNTAX_ERROR,
                            "VALUES lists must all be the same length",
                            items.first().map_or(-1, location),
                        ));
                    }
                    if items.len() > columns.len() {
                        return Err(self.err_at(
                            SqlState::SYNTAX_ERROR,
                            "INSERT has more expressions than target columns",
                            location(&items[columns.len()]),
                        ));
                    }
                    if explicit && items.len() < columns.len() {
                        return Err(self.err_at(
                            SqlState::SYNTAX_ERROR,
                            "INSERT has more target columns than expressions",
                            columns[items.len()].at,
                        ));
                    }
                    let mut row = Vec::with_capacity(items.len());
                    for ((e, i), to) in bound.into_iter().zip(items).zip(&columns) {
                        row.push(match e {
                            Some(e) => Some(self.inserted(table, *to, e, location(i))?),
                            None => {
                                self.default_of_part(*to)?;
                                None
                            }
                        });
                    }
                    out.push(row);
                }
                self.clause = Clause::Other;
                rows = Some(out);
            }
            Some(N::SelectStmt(sel)) => {
                self.scopes.push(super::Scope::default());
                let q = self.select_stmt(sel, true);
                self.scopes.pop();
                let (rel, output) = q?;
                if output.len() > columns.len() {
                    // At the first extra expression, as exprLocation finds it.
                    let loc = self.written.get(columns.len()).copied().unwrap_or(-1);
                    return Err(self.err_at(
                        SqlState::SYNTAX_ERROR,
                        "INSERT has more expressions than target columns",
                        loc,
                    ));
                }
                if output.len() < columns.len() && explicit {
                    return Err(self.err_at(
                        SqlState::SYNTAX_ERROR,
                        "INSERT has more target columns than expressions",
                        columns[output.len()].at,
                    ));
                }
                query = Some((rel, output));
                rows = None;
            }
            Some(_) => return Err(SqlError::unsupported("this INSERT source")),
        }
        let (rows, query) = match (rows, query) {
            (Some(rows), _) => (rows, None),
            (None, query) => {
                let (rel, output) = query.unwrap_or_else(|| (unreachable_rows(), Vec::new()));
                let mut bare = std::mem::take(&mut self.bare);
                // An assignment error points at the query's output expression.
                let written = std::mem::take(&mut self.written);
                let mut row = Vec::with_capacity(output.len());
                for (k, c) in output.iter().enumerate() {
                    // A literal without a type becomes the column's own.
                    let e = match bare.iter().position(|(i, _)| *i == k) {
                        Some(i) => bare.swap_remove(i).1,
                        None => Expr::Col { id: c.id, ty: c.ty },
                    };
                    let loc = written.get(k).copied().unwrap_or(-1);
                    row.push(Some(self.inserted(table, columns[k], e, loc)?));
                }
                (vec![row], Some(rel))
            }
        };
        // From here on nothing but the table is in scope.
        self.scope().items = self.scope().hidden.drain(..).map(|(i, _)| i).collect();
        let conflict = s.on_conflict_clause.as_deref();
        let mut conflict = conflict
            .map(|c| self.on_conflict(c, (table, &to.ids, &to.alias)))
            .transpose()?;
        // RETURNING sees the inserted row under the table's name.
        let shown_row = self.row_of(table, "*INSERT*");
        self.scope().items = vec![to.item(&shown_row)];
        let mut returning = self.returning(&s.returning_list)?;
        // All that is wrong with the statement itself has been told.
        let mut full: Vec<Vec<Option<Expr>>> = Vec::with_capacity(rows.len());
        let mut below = Vec::new();
        if let Some(route) = &to.route {
            let one = match &rows[..] {
                [one] if query.is_none() => Some(one),
                _ => None,
            };
            let sets = columns.iter().take(rows.first().map_or(0, Vec::len));
            let sets = sets.enumerate().map(|(k, to)| Sets {
                column: to.col,
                part: !to.part.is_empty(),
                only_default: one.is_some_and(|row| row[k].is_none()),
            });
            if let Some(e) = route.refuses(sets.collect()) {
                return Ok(self.refused(e));
            }
        }
        for row in rows {
            let mut given: Vec<Option<Expr>> = vec![None; table.columns.len()];
            for (to, e) in columns.iter().zip(row) {
                if let Some(e) = e {
                    put(&mut given, table, to.col, e)?;
                }
            }
            full.push(match &to.route {
                Some(route) => route.row(self, given, &mut below)?,
                None => given,
            });
        }
        let (table, _) = to.table();
        let row = match &to.route {
            Some(_) => self.row_of(table, "*INSERT*"),
            None => shown_row.clone(),
        };
        if let Some(route) = &to.route {
            let all = returning.iter_mut().map(|(_, e)| e);
            route.put((&shown_row, &row), all)?;
        }
        let given = |r: &Vec<Option<Expr>>| (0..r.len()).filter(|i| r[*i].is_some()).collect();
        let given: Vec<usize> = full
            .iter()
            .flat_map(|r| -> Vec<usize> { given(r) })
            .collect();
        let taken = self.takes_given(table, given.into_iter(), s.r#override);
        // Read once, whatever rows want them.
        let mut defaults: Vec<Option<Expr>> = vec![None; table.columns.len()];
        let mut full_rows = Vec::with_capacity(full.len());
        for given in full {
            let mut vals = Vec::with_capacity(given.len());
            for (i, v) in given.into_iter().enumerate() {
                let v = v.filter(|_| taken || table.columns[i].identity.is_none());
                vals.push(match (v, &defaults[i]) {
                    (Some(e), _) => e,
                    (None, Some(e)) => e.clone(),
                    (None, None) => {
                        let e = self.default_value(table, i)?;
                        defaults[i].insert(e).clone()
                    }
                });
            }
            full_rows.push(vals);
        }
        let project = |input, rows: Vec<Vec<Expr>>| Rel::Project {
            input: Box::new(input),
            exprs: row
                .iter()
                .copied()
                .zip(rows.into_iter().flatten())
                .collect(),
        };
        let mut source = match query {
            Some(rel) => project(rel, full_rows),
            None => {
                // A row of calls that give rows is a query without a FROM.
                let mut first: Vec<&mut Expr> = full_rows.iter_mut().take(1).flatten().collect();
                match self.expand_sets(super::sets::one_row(), &mut first) {
                    Rel::Values { .. } => Rel::Values {
                        rows: full_rows,
                        cols: { row.iter().zip(&table.columns) }
                            .map(|(id, c)| (*id, c.ty))
                            .collect(),
                    },
                    sets => project(sets, full_rows),
                }
            }
        };
        let mut rels = vec![&mut source];
        let mut exprs: Vec<&mut Expr> = returning.iter_mut().map(|(_, e)| e).collect();
        if let Some(c) = &mut conflict
            && let Some(u) = &mut c.update
            && let Statement::Update {
                source,
                assignments,
                ..
            } = &mut *u.update
        {
            rels.push(source);
            exprs.extend(assignments.iter_mut().map(|(_, e)| e));
        }
        self.with_over(rels, exprs);
        self.scopes.pop();
        let (check, options) = self.tests(&to, &row)?;
        Ok(Statement::Insert {
            table: Arc::clone(table),
            source,
            returning,
            row,
            check,
            conflict,
            options,
        })
    }

    /// `e` as a new row's column, or as a part of it, the rest being null.
    fn inserted(&mut self, table: &TableDef, to: Target<'_>, e: Expr, loc: i32) -> SqlResult<Expr> {
        let none = Expr::Const {
            value: Value::Null,
            ty: table.columns[to.col].ty,
            slot: None,
        };
        let clause = std::mem::replace(&mut self.clause, Clause::InsertTarget);
        let e = self.assign_to(table, to, (none, -1), e, loc);
        self.clause = clause;
        e
    }

    /// `RETURNING`.
    pub(crate) fn returning(&mut self, list: &[Node]) -> SqlResult<Vec<(OutputColumn, Expr)>> {
        if list.is_empty() {
            return Ok(Vec::new());
        }
        self.clause = Clause::Returning;
        let mut out = Vec::new();
        for n in list {
            let Some(N::ResTarget(r)) = inner(n) else {
                continue;
            };
            let empty = Node::default();
            let val = r.val.as_deref().unwrap_or(&empty);
            if let Some(all) = self.star(r, 0)? {
                for t in all {
                    let (name, ty) = (t.name, t.expr.ty());
                    let id = self.new_col("", &name);
                    out.push((OutputColumn { name, ty, id }, t.expr));
                }
                continue;
            }
            let e = self.expr(val)?;
            let e = self.resolve_unknown_as_text(e);
            let name = if r.name.is_empty() {
                super::target::figure_colname(val).0.to_string()
            } else {
                r.name.clone()
            };
            let id = self.new_col("", &name);
            out.push((
                OutputColumn {
                    name,
                    ty: e.ty(),
                    id,
                },
                e,
            ));
        }
        self.clause = Clause::Other;
        Ok(out)
    }
}

/// Makes `e` the value of column `col` in `row`, over the parts it was given.
fn put(row: &mut [Option<Expr>], table: &TableDef, col: usize, e: Expr) -> SqlResult<()> {
    row[col] = Some(match row[col].take() {
        Some(prior) => after(prior, e, &table.columns[col].name)?,
        None => e,
    });
    Ok(())
}
