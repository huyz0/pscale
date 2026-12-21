//! `transformSelectStmt`: the select list, `WHERE`, grouping, `HAVING`, `ORDER BY`,
//! `DISTINCT`, `LIMIT`, and `VALUES`.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{LimitOption, Node, SelectStmt, SetOperation};

use super::{Binder, Clause, OutputColumn, inner, location};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{ColId, Expr, Rel, SortKey, Value};
use crate::types::{SqlType, UNKNOWN};

use super::target::Target;

impl Binder<'_> {
    /// Binds a `SELECT` (or `VALUES`) at the current query level, which the caller has
    /// pushed. Returns the relation and its visible columns.
    pub(crate) fn select_stmt(
        &mut self,
        s: &SelectStmt,
        _expected: Option<usize>,
    ) -> SqlResult<(Rel, Vec<OutputColumn>)> {
        if self.scopes.is_empty() {
            self.scopes.push(super::Scope::default());
        }
        if s.with_clause.is_some() {
            return Err(SqlError::unsupported("WITH"));
        }
        if s.op != SetOperation::SetopNone as i32 && s.op != 0 {
            // transformSetOperationTree analyses each leg as its own query first, so a leg's
            // own errors are Postgres's; the set operation is refused after.
            for leg in [s.larg.as_deref(), s.rarg.as_deref()].into_iter().flatten() {
                self.scopes.push(super::Scope::default());
                let bound = self.select_stmt(leg, None);
                self.scopes.pop();
                bound?;
            }
            return Err(SqlError::unsupported("UNION, INTERSECT and EXCEPT"));
        }
        if s.into_clause.is_some() {
            return Err(SqlError::unsupported("SELECT INTO"));
        }
        if !s.window_clause.is_empty() {
            return Err(SqlError::unsupported("WINDOW"));
        }
        if s.limit_option == LimitOption::WithTies as i32 {
            return Err(SqlError::unsupported("FETCH ... WITH TIES"));
        }
        if !s.values_lists.is_empty() {
            return self.values(s);
        }
        let from = self.bind_from(&s.from_clause)?;
        self.locking_clause(&s.locking_clause)?;
        // The select list.
        self.clause = Clause::Select;
        let mut targets = self.target_list(&s.target_list)?;
        // WHERE.
        let pred = match s.where_clause.as_deref() {
            Some(w) => {
                self.clause = Clause::Where;
                let e = self.expr(w)?;
                Some(self.coerce_boolean(e, "WHERE", location(w))?)
            }
            None => None,
        };
        // HAVING.
        let having = match s.having_clause.as_deref() {
            Some(h) => {
                self.clause = Clause::Having;
                let e = self.expr(h)?;
                Some(self.coerce_boolean(e, "HAVING", location(h))?)
            }
            None => None,
        };
        // ORDER BY, then GROUP BY (Postgres's order), then DISTINCT.
        self.clause = Clause::OrderBy;
        let order = self.sort_clause(&s.sort_clause, &mut targets)?;
        self.clause = Clause::GroupBy;
        let groups = self.group_clause(&s.group_clause, &mut targets)?;
        let distinct = !s.distinct_clause.is_empty();
        if distinct && s.distinct_clause.iter().any(|n| n.node.is_some()) {
            // transformDistinctOnClause's check, then the refusal.
            let mut on = Vec::with_capacity(s.distinct_clause.len());
            for n in &s.distinct_clause {
                on.push((
                    self.target_for(n, &mut targets, "DISTINCT ON")?,
                    location(n),
                ));
            }
            let matches =
                |a: usize, b: usize| a == b || self.same(&targets[a].expr, &targets[b].expr);
            let skipped = order
                .iter()
                .any(|k| !on.iter().any(|&(d, _)| matches(d, k.0)));
            let unmatched = on
                .iter()
                .find(|&&(d, _)| !order.iter().any(|k| matches(d, k.0)));
            if skipped && let Some(&(_, loc)) = unmatched {
                return Err(self.err_at(
                    SqlState::INVALID_COLUMN_REFERENCE,
                    "SELECT DISTINCT ON expressions must match initial ORDER BY expressions",
                    loc,
                ));
            }
            return Err(SqlError::unsupported("DISTINCT ON"));
        }
        if distinct {
            for k in &order {
                let in_list = targets
                    .iter()
                    .any(|t| !t.junk && self.same(&t.expr, &targets[k.0].expr));
                if targets[k.0].junk && !in_list {
                    return Err(self.err_at(
                        SqlState::INVALID_COLUMN_REFERENCE,
                        "for SELECT DISTINCT, ORDER BY expressions must appear in select list",
                        k.3,
                    ));
                }
            }
        }
        // LIMIT and OFFSET.
        self.clause = Clause::Offset;
        let offset = self.limit_arg(s.limit_offset.as_deref(), "OFFSET")?;
        self.clause = Clause::Limit;
        let limit = self.limit_arg(s.limit_count.as_deref(), "LIMIT")?;
        self.clause = Clause::Other;

        // Unknown-typed outputs resolve to text (resolveTargetListUnknowns).
        for t in &mut targets {
            let e = std::mem::replace(
                &mut t.expr,
                Expr::Const {
                    value: Value::Null,
                    ty: SqlType::new(UNKNOWN),
                    slot: None,
                },
            );
            t.expr = self.resolve_unknown_as_text(e);
        }

        let mut rel = from.unwrap_or(Rel::Values {
            rows: vec![Vec::new()],
            cols: Vec::new(),
        });
        if let Some(p) = pred {
            rel = Rel::Filter {
                input: Box::new(rel),
                pred: p,
            };
        }
        let mut having = having;
        let aggs = std::mem::take(&mut self.scope().aggs);
        if !aggs.is_empty() || !groups.is_empty() || having.is_some() {
            rel = self.aggregate_rel(rel, &groups, aggs, &mut targets, &mut having)?;
            if let Some(h) = having {
                rel = Rel::Filter {
                    input: Box::new(rel),
                    pred: h,
                };
            }
        }
        // Project every target, junk included.
        let mut exprs = Vec::with_capacity(targets.len());
        let mut ids: Vec<ColId> = Vec::with_capacity(targets.len());
        // The values move into the projection; above it a target is its column.
        for t in &mut targets {
            let id = self.new_col("", &t.name);
            ids.push(id);
            let ty = t.expr.ty();
            exprs.push((id, std::mem::replace(&mut t.expr, Expr::Col { id, ty })));
        }
        rel = Rel::Project {
            input: Box::new(rel),
            exprs,
        };
        let visible: Vec<ColId> = targets
            .iter()
            .zip(&ids)
            .filter(|(t, _)| !t.junk)
            .map(|(_, id)| *id)
            .collect();
        if distinct {
            let out = rel.output();
            let mut groups = Vec::new();
            let mut map = Vec::new();
            for (id, ty) in out.iter().filter(|(id, _)| visible.contains(id)) {
                let g = self.new_col("", "?column?");
                groups.push((g, Expr::Col { id: *id, ty: *ty }));
                map.push((*id, g, *ty));
            }
            rel = Rel::Aggregate {
                input: Box::new(rel),
                groups,
                aggs: Vec::new(),
            };
            // Sort keys and the output now read the distinct relation's columns.
            for (old, new, _) in &map {
                for id in ids.iter_mut().filter(|i| **i == *old) {
                    *id = *new;
                }
            }
        }
        if !order.is_empty() {
            let keys = order
                .iter()
                .map(|(i, desc, nulls_first, _)| SortKey {
                    expr: Expr::Col {
                        id: ids[*i],
                        ty: targets[*i].expr.ty(),
                    },
                    descending: *desc,
                    nulls_first: *nulls_first,
                })
                .collect();
            rel = Rel::Sort {
                input: Box::new(rel),
                keys,
            };
        }
        if limit.is_some() || offset.is_some() {
            rel = Rel::Limit {
                input: Box::new(rel),
                limit,
                offset,
            };
        }
        let output: Vec<OutputColumn> = targets
            .iter()
            .zip(&ids)
            .filter(|(t, _)| !t.junk)
            .map(|(t, id)| OutputColumn {
                name: t.name.clone(),
                ty: t.expr.ty(),
                id: *id,
            })
            .collect();
        let keep: Vec<ColId> = output.iter().map(|c| c.id).collect();
        Ok((super::from::keep_only(rel, &keep), output))
    }

    /// `transformLockingClause`'s name check, then the refusal once analysis ends.
    fn locking_clause(&mut self, list: &[Node]) -> SqlResult<()> {
        use pg_query::protobuf::LockClauseStrength as S;
        for n in list {
            let Some(N::LockingClause(l)) = inner(n) else {
                continue;
            };
            let what = match S::try_from(l.strength) {
                Ok(S::LcsForkeyshare) => "FOR KEY SHARE",
                Ok(S::LcsForshare) => "FOR SHARE",
                Ok(S::LcsFornokeyupdate) => "FOR NO KEY UPDATE",
                _ => "FOR UPDATE",
            };
            for r in &l.locked_rels {
                let Some(N::RangeVar(rv)) = inner(r) else {
                    continue;
                };
                let found = self
                    .scope()
                    .items
                    .iter()
                    .any(|i| i.name.as_deref() == Some(rv.relname.as_str()));
                if !found {
                    return Err(self.err_at(
                        SqlState::UNDEFINED_TABLE,
                        format!(
                            "relation \"{}\" in {what} clause not found in FROM clause",
                            rv.relname
                        ),
                        rv.location,
                    ));
                }
            }
            self.refuse_later("FOR UPDATE and FOR SHARE");
        }
        Ok(())
    }

    /// The aggregation: group keys and aggregates become columns, and every expression above
    /// reads them. Raises Postgres's grouping error for an ungrouped column.
    fn aggregate_rel(
        &mut self,
        input: Rel,
        groups: &[usize],
        aggs: Vec<crate::ir::AggCall>,
        targets: &mut [Target],
        having: &mut Option<Expr>,
    ) -> SqlResult<Rel> {
        let mut group_cols: Vec<(ColId, Expr)> = Vec::with_capacity(groups.len());
        for &g in groups {
            let id = self.new_col("", "?column?");
            group_cols.push((id, targets[g].expr.clone()));
        }
        // Columns functionally dependent on a grouped primary key are grouped too.
        let produced = {
            let mut p = Vec::new();
            input.walk(&mut |r| p.extend(r.output().into_iter().map(|(id, _)| id)));
            p
        };
        let mut extra: Vec<(ColId, Expr)> = Vec::new();
        input.walk(&mut |r| {
            if let Rel::Scan { table, cols } = r
                && let Some(pk) = &table.primary_key
            {
                let grouped = pk.iter().all(|&k| {
                    group_cols
                        .iter()
                        .any(|(_, e)| matches!(e, Expr::Col { id, .. } if *id == cols[k]))
                });
                if grouped {
                    for (i, &c) in cols.iter().enumerate() {
                        let listed = group_cols
                            .iter()
                            .any(|(_, e)| matches!(e, Expr::Col { id, .. } if *id == c));
                        if !listed {
                            extra.push((
                                c,
                                Expr::Col {
                                    id: c,
                                    ty: table.columns[i].ty,
                                },
                            ));
                        }
                    }
                }
            }
        });
        for (c, e) in extra {
            let _ = c;
            let id = self.new_col("", "?column?");
            group_cols.push((id, e));
        }
        let agg_cols: Vec<(ColId, crate::ir::AggCall)> = aggs
            .into_iter()
            .map(|a| (self.new_col("", a.name), a))
            .collect();
        for t in targets.iter_mut() {
            t.expr = self.regroup(&t.expr, &group_cols, &agg_cols, &produced)?;
        }
        if let Some(h) = having.as_mut() {
            *h = self.regroup(h, &group_cols, &agg_cols, &produced)?;
        }
        Ok(Rel::Aggregate {
            input: Box::new(input),
            groups: group_cols,
            aggs: agg_cols,
        })
    }

    /// Rewrites an expression over the aggregate's output: a grouped expression becomes its
    /// column, an aggregate its column; any other column of this level is an error.
    fn regroup(
        &self,
        e: &Expr,
        groups: &[(ColId, Expr)],
        aggs: &[(ColId, crate::ir::AggCall)],
        produced: &[ColId],
    ) -> SqlResult<Expr> {
        if let Some((id, g)) = groups.iter().find(|(_, g)| self.same(g, e)) {
            return Ok(Expr::Col {
                id: *id,
                ty: g.ty(),
            });
        }
        match e {
            Expr::Agg { index, ty } => Ok(Expr::Col {
                id: aggs[*index].0,
                ty: *ty,
            }),
            Expr::Col { id, .. } if produced.contains(id) => {
                let (rel, col) = self.names.get(*id);
                let shown = if rel.is_empty() {
                    col.to_string()
                } else {
                    format!("{rel}.{col}")
                };
                Err(SqlError::new(
                    SqlState::GROUPING_ERROR,
                    format!(
                        "column \"{shown}\" must appear in the GROUP BY clause or be used in an aggregate function"
                    ),
                ))
            }
            Expr::Subquery {
                correlated: true,
                rel,
                ..
            } => {
                let mut free = Vec::new();
                rel.free_columns(&mut free);
                if let Some(id) = free.iter().find(|id| {
                    produced.contains(id)
                        && !groups
                            .iter()
                            .any(|(_, g)| matches!(g, Expr::Col { id: g, .. } if g == *id))
                }) {
                    let (r, col) = self.names.get(*id);
                    return Err(SqlError::new(
                        SqlState::GROUPING_ERROR,
                        format!("subquery uses ungrouped column \"{r}.{col}\" from outer query"),
                    ));
                }
                let mut out = e.clone();
                remap_outer(&mut out, groups);
                Ok(out)
            }
            _ => {
                let mut out = e.clone();
                let mut kids = Vec::new();
                for c in e.children() {
                    kids.push(self.regroup(c, groups, aggs, produced)?);
                }
                for (slot, k) in out.children_mut().into_iter().zip(kids) {
                    *slot = k;
                }
                Ok(out)
            }
        }
    }
}

/// Inside a correlated subquery of an aggregated query, outer references to grouped
/// columns read the group's column.
fn remap_outer(e: &mut Expr, groups: &[(ColId, Expr)]) {
    if let Expr::Col { id, ty } = e
        && let Some((g, _)) = groups
            .iter()
            .find(|(_, x)| matches!(x, Expr::Col { id: c, .. } if c == id))
    {
        *e = Expr::Col { id: *g, ty: *ty };
        return;
    }
    if let Expr::Subquery { rel, .. } = e {
        remap_rel(rel, groups);
    }
    for c in e.children_mut() {
        remap_outer(c, groups);
    }
}

fn remap_rel(r: &mut Rel, groups: &[(ColId, Expr)]) {
    match r {
        Rel::Scan { .. } => {}
        Rel::Values { rows, .. } => rows
            .iter_mut()
            .flatten()
            .for_each(|e| remap_outer(e, groups)),
        Rel::Filter { input, pred } => {
            remap_outer(pred, groups);
            remap_rel(input, groups);
        }
        Rel::Project { input, exprs } => {
            exprs.iter_mut().for_each(|(_, e)| remap_outer(e, groups));
            remap_rel(input, groups);
        }
        Rel::Join {
            left, right, on, ..
        } => {
            if let Some(o) = on {
                remap_outer(o, groups);
            }
            remap_rel(left, groups);
            remap_rel(right, groups);
        }
        Rel::Aggregate {
            input,
            groups: g,
            aggs,
        } => {
            g.iter_mut().for_each(|(_, e)| remap_outer(e, groups));
            for (_, a) in aggs.iter_mut() {
                if let Some(x) = a.arg.as_mut() {
                    remap_outer(x, groups);
                }
                if let Some(x) = a.filter.as_mut() {
                    remap_outer(x, groups);
                }
            }
            remap_rel(input, groups);
        }
        Rel::Sort { input, keys } => {
            keys.iter_mut()
                .for_each(|k| remap_outer(&mut k.expr, groups));
            remap_rel(input, groups);
        }
        Rel::Limit {
            input,
            limit,
            offset,
        } => {
            limit
                .iter_mut()
                .chain(offset.iter_mut())
                .for_each(|e| remap_outer(e, groups));
            remap_rel(input, groups);
        }
    }
}
