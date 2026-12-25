//! `transformSelectStmt`: the select list, `WHERE`, grouping, `HAVING`, `ORDER BY`,
//! `DISTINCT`, `LIMIT`, and `VALUES`.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{LimitOption, SelectStmt};

use super::drawn::Around;
use super::{Binder, Clause, OutputColumn, inner, location};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{ColId, Expr, Rel, SortKey, Value};
use crate::types::{SqlType, UNKNOWN};

impl Binder<'_> {
    /// Binds a `SELECT` (or `VALUES`) at the current query level, which the caller has
    /// pushed. Returns the relation and its visible columns. Where its rows are `inserted`,
    /// literals and parameters of no type are left for the caller in [`Binder::bare`].
    pub(crate) fn select_stmt(
        &mut self,
        s: &SelectStmt,
        inserted: bool,
    ) -> SqlResult<(Rel, Vec<OutputColumn>)> {
        let nested = !self.scopes.is_empty();
        if !nested {
            self.scopes.push(super::Scope::default());
        }
        let bound = if super::setops::is_set_operation(s) {
            self.set_operation(s, nested)?
        } else {
            self.with_clause(s.with_clause.as_ref())?;
            self.no_into(s, nested)?;
            self.select_itself(s, inserted)?
        };
        self.draw_over(s);
        Ok(super::with::over(self, bound))
    }

    /// The same of one that is no set operation, below its `WITH`.
    fn select_itself(
        &mut self,
        s: &SelectStmt,
        inserted: bool,
    ) -> SqlResult<(Rel, Vec<OutputColumn>)> {
        if s.limit_option == LimitOption::WithTies as i32 {
            return Err(SqlError::unsupported("FETCH ... WITH TIES"));
        }
        if !s.values_lists.is_empty() {
            return self.values(s);
        }
        self.scope().level.locked |= !s.locking_clause.is_empty();
        let first_agg = self.agg_calls.len();
        let drawn = self.drawn_items();
        let from = self.bind_from(&s.from_clause)?;
        self.scope().windows.named = (s.window_clause.iter())
            .filter_map(|n| match inner(n) {
                Some(N::WindowDef(w)) => Some(super::window::Named::new((**w).clone(), None)),
                _ => None,
            })
            .collect();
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
        let mut order = self.sort_clause(&s.sort_clause, &mut targets)?;
        let sorted = !order.is_empty();
        self.clause = Clause::GroupBy;
        let groups = self.group_clause(&s.group_clause, &mut targets)?;
        // What `DISTINCT ON` adds to it comes behind.
        let ordered = order.len();
        let mut distinct = !s.distinct_clause.is_empty();
        // The targets of `DISTINCT ON`.
        let mut first_of: Vec<usize> = Vec::new();
        if distinct && s.distinct_clause.iter().any(|n| n.node.is_some()) {
            distinct = false;
            // It may hold what `ORDER BY` may.
            self.clause = Clause::OrderBy;
            // transformDistinctOnClause's check, then the refusal.
            let mut on = Vec::with_capacity(s.distinct_clause.len());
            for n in &s.distinct_clause {
                on.push((
                    self.target_for(n, &mut targets, "DISTINCT ON")?,
                    location(n),
                ));
            }
            // Postgres matches select-list entries, not equal expressions: an ORDER BY
            // position naming a second copy of the DISTINCT ON expression does not match.
            // Those that match come first: none is after one that does not, nor left out then.
            let mut rest = order
                .iter()
                .skip_while(|k| on.iter().any(|&(d, _)| d == k.0));
            let skipped = rest.next().is_some();
            let late = rest.find_map(|k| on.iter().find(|&&(d, _)| d == k.0));
            let left = || on.iter().find(|&&(d, _)| !order.iter().any(|k| d == k.0));
            if skipped && let Some(&(_, loc)) = late.or_else(left) {
                return Err(self.err_at(
                    SqlState::INVALID_COLUMN_REFERENCE,
                    "SELECT DISTINCT ON expressions must match initial ORDER BY expressions",
                    loc,
                ));
            }
            // It sorts by those that `ORDER BY` leaves out, after the others.
            for (i, loc) in on {
                if first_of.contains(&i) {
                    continue;
                }
                first_of.push(i);
                if !order.iter().any(|k| k.0 == i) {
                    self.compared(targets[i].expr.ty().oid, loc)?;
                    order.push((i, false, false, loc));
                }
            }
        }
        if distinct {
            for t in targets.iter().filter(|t| !t.junk) {
                let at = t.source.and_then(|i| match inner(&s.target_list[i]) {
                    Some(N::ResTarget(r)) => r.val.as_deref().map(location),
                    _ => None,
                });
                self.compared(t.expr.ty().oid, at.unwrap_or(-1))?;
            }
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
        // The windows, whose keys are numbered after those of the other clauses.
        if !self.scope().windows.named.is_empty() {
            let sorted = order.iter().map(|k| k.0).chain(groups.iter().copied());
            let mut numbered: Vec<usize> = Vec::new();
            for i in sorted.chain((0..targets.len()).filter(|&i| distinct && !targets[i].junk)) {
                if !numbered.contains(&i) && !targets[i].expr.has_window() {
                    numbered.push(i);
                }
            }
            let keys = numbered.iter().map(|&i| targets[i].expr.clone());
            self.window_definitions(keys.collect())?;
        }
        self.clause = Clause::Other;

        let at = |t: &super::target::Target| match t.source.map(|i| inner(&s.target_list[i])) {
            Some(Some(N::ResTarget(r))) => r.val.as_deref().map_or(r.location, location),
            _ => -1,
        };
        self.written = targets.iter().filter(|t| !t.junk).map(at).collect();
        // Unknown-typed outputs resolve to text (resolveTargetListUnknowns).
        self.bare.clear();
        for (i, t) in targets.iter_mut().enumerate() {
            let e = std::mem::replace(
                &mut t.expr,
                Expr::Const {
                    value: Value::Null,
                    ty: SqlType::new(UNKNOWN),
                    slot: None,
                },
            );
            let untyped = matches!(e, Expr::Const { .. } | Expr::Param { .. });
            // One it sorts or groups by has become text.
            let key = distinct || order.iter().any(|k| k.0 == i) || groups.contains(&i);
            if inserted && !key && !t.junk && untyped && e.ty().oid == UNKNOWN {
                self.bare.push((i, e));
                t.expr = self.resolve_unknown_as_text(t.expr.clone());
                continue;
            }
            t.expr = self.resolve_unknown_as_text(e);
        }

        let mut from = from;
        let gives_rows = targets.iter().any(|t| t.expr.gives_rows());
        let refuses = [
            (!s.distinct_clause.is_empty(), "DISTINCT clause"),
            (!s.group_clause.is_empty(), "GROUP BY clause"),
            (having.is_some(), "HAVING clause"),
            (!self.scope().aggs.is_empty(), "aggregate functions"),
            (!self.scope().windows.calls.is_empty(), "window functions"),
            (gives_rows, "set-returning functions in the target list"),
        ];
        let refuses = refuses
            .into_iter()
            .find_map(|(has, what)| has.then_some(what));
        let level = &mut self.scope().level;
        level.refuses = refuses;
        level.apart = !order.is_empty()
            || limit.is_some()
            || offset.is_some()
            || s.with_clause.is_some()
            || !s.locking_clause.is_empty()
            || gives_rows
            || targets.iter().any(|t| t.expr.is_volatile());
        let marks = self.locking_clause(&s.locking_clause, from.as_mut(), pred.as_ref())?;
        let around = Around {
            order: &order[..ordered],
            locks: self.locked(&s.locking_clause),
            offset: offset.as_ref(),
            limit: limit.as_ref(),
        };
        let conditions = (pred.as_ref(), having.as_ref());
        // Those that `ORDER BY` has come first, in its order.
        let place = |i: &usize| order.iter().position(|k| k.0 == *i);
        let mut on = first_of.clone();
        on.sort_by_key(place);
        self.draw_select(
            (&targets, &groups),
            (distinct, on),
            conditions,
            &around,
            drawn,
        );
        self.note_calls(&targets);
        let mut rel = from.unwrap_or_else(super::sets::one_row);
        if let Some(p) = pred {
            rel = Rel::Filter {
                input: Box::new(rel),
                pred: p,
            };
        }
        let mut having = having;
        let aggs = std::mem::take(&mut self.scope().aggs);
        if !aggs.is_empty() || !groups.is_empty() || having.is_some() {
            let calls = !aggs.is_empty();
            rel = self.aggregate_rel(rel, &groups, aggs, &mut targets, &mut having, s)?;
            if calls && self.scope().reads_step {
                return Err(self.err_at(
                    SqlState::INVALID_RECURSION,
                    "aggregate functions are not allowed in a recursive query's recursive term",
                    self.agg_calls.get(first_agg).copied().unwrap_or(-1),
                ));
            }
            if let Some(h) = having {
                rel = Rel::Filter {
                    input: Box::new(rel),
                    pred: h,
                };
            }
        }
        if !self.scope().windows.calls.is_empty() {
            let mut values: Vec<&mut Expr> = targets.iter_mut().map(|t| &mut t.expr).collect();
            rel = self.window_rel(rel, &mut values);
        }
        // So is a function that does something called in the order that rows are given
        // (`make_sort_input_target`).
        let acts = |(i, t): (usize, &super::target::Target)| {
            t.expr.acts() && !order.iter().any(|k| k.0 == i)
        };
        let sets_last = sorted
            && !distinct
            && (targets.iter().any(|t| t.expr.gives_rows())
                || targets.iter().enumerate().any(acts))
            && !order.iter().any(|k| targets[k.0].expr.gives_rows());
        if sets_last {
            rel = self.sort_before_sets(rel, &order, &mut targets);
            rel = first(rel, first_of.iter().map(|&i| targets[i].expr.clone()));
        }
        let mut values: Vec<&mut Expr> = targets.iter_mut().map(|t| &mut t.expr).collect();
        rel = self.expand_sets(rel, &mut values);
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
        if !order.is_empty() && !sets_last {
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
            rel = first(rel, first_of.iter().map(|&i| targets[i].expr.clone()));
        }
        rel = super::locks::lock(rel, marks);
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
}

/// The first of those rows of `rel` that are equal in `on`, if there are any such columns.
fn first(rel: Rel, on: impl Iterator<Item = Expr>) -> Rel {
    let on: Vec<Expr> = on.collect();
    match on.is_empty() {
        true => rel,
        false => Rel::First {
            input: Box::new(rel),
            on,
        },
    }
}
