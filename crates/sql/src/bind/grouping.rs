//! Grouping: group keys and aggregates become the aggregate's columns, and Postgres's
//! grouping errors (`check_ungrouped_columns`) for a column read outside them.

use pg_query::NodeRef;
use pg_query::protobuf::{ColumnRef, Node, SelectStmt};

use super::Binder;
use super::target::Target;
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{ArrayForm, ColId, Expr, Rel, WindowCall};

/// A column read outside the grouping: in the query itself, or from a correlated subquery.
enum Ungrouped {
    Column(ColId),
    /// In what a merged column of a join is made of.
    Merged(ColId),
    Outer(ColId),
    /// A whole row of this item of `FROM`.
    Whole(std::sync::Arc<str>),
    /// In a direct argument of the aggregate of this number.
    Direct(ColId, usize),
}

/// Every node in `n`, those in arrays and subscripts too, which `nodes` leaves out.
fn within(n: &Node) -> Vec<NodeRef<'_>> {
    let mut all = Vec::new();
    let mut todo = vec![n];
    while let Some(n) = todo.pop() {
        for (n, ..) in n.node.iter().flat_map(|n| n.nodes()) {
            match n {
                NodeRef::AArrayExpr(a) => todo.extend(&a.elements),
                NodeRef::SubLink(s) => todo.extend(s.testexpr.as_deref()),
                NodeRef::RowExpr(r) => todo.extend(&r.args),
                NodeRef::AIndirection(a) => {
                    todo.extend(a.arg.as_deref());
                    todo.extend(&a.indirection);
                }
                NodeRef::AIndices(a) => {
                    todo.extend(a.lidx.as_deref());
                    todo.extend(a.uidx.as_deref());
                }
                _ => {}
            }
            all.push(n);
        }
    }
    all
}

/// Whether `c` names `rel.col`, written bare or qualified (by any relation when `rel` is
/// `None`).
fn refers_to(c: &ColumnRef, rel: Option<&str>, col: &str) -> bool {
    let names: Vec<&str> = c.fields.iter().filter_map(super::string).collect();
    match names.as_slice() {
        [.., r, c] => *c == col && rel.is_none_or(|rel| *r == rel),
        [c] => *c == col,
        [] => false,
    }
}

/// A `*` or `rel.*`: Postgres places an ungrouped column taken from a star at the star. The
/// select-list entry searched holds the star alone, so the star is the column's.
fn is_star(c: &ColumnRef) -> bool {
    matches!(
        c.fields.last().and_then(|f| f.node.as_ref()),
        Some(pg_query::NodeEnum::AStar(_))
    )
}

/// The direct arguments that `u` is in, as written.
fn direct_of<'a>(u: &Ungrouped, directs: &'a [(usize, Vec<Node>)]) -> Option<Vec<&'a Node>> {
    let Ungrouped::Direct(_, i) = u else {
        return None;
    };
    let (_, args) = directs.iter().find(|(of, _)| of == i)?;
    Some(args.iter().collect())
}

/// What an expression above an aggregation is rewritten by.
struct Above<'a> {
    groups: &'a [(ColId, Expr)],
    /// The groups by what the merged columns in them are, if the query has any.
    unmerged: &'a [Expr],
    aggs: &'a [(ColId, crate::ir::AggCall)],
    /// The query's window function calls, as they read the aggregation's input.
    calls: &'a [(usize, WindowCall)],
    /// The columns below the aggregation.
    produced: &'a [ColId],
}

impl Binder<'_> {
    /// The aggregation: group keys and aggregates become columns, and every expression above
    /// reads them. Raises Postgres's grouping error for an ungrouped column.
    pub(super) fn aggregate_rel(
        &mut self,
        input: Rel,
        groups: &[usize],
        aggs: Vec<crate::ir::AggCall>,
        targets: &mut [Target],
        having: &mut Option<Expr>,
        raw: &SelectStmt,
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
        self.note_grouped(&input, &extra, targets, having.as_ref());
        for (_, e) in extra {
            let id = self.new_col("", "?column?");
            group_cols.push((id, e));
        }
        let mut agg_cols: Vec<(ColId, crate::ir::AggCall)> = aggs
            .into_iter()
            .map(|a| (self.new_col("", a.name), a))
            .collect();
        // check_ungrouped_columns walks the select list, then the targets ORDER BY added,
        // then HAVING: an error is placed at the column's reference in that part.
        let directs = std::mem::take(&mut self.scope().directs);
        let mut windows = std::mem::take(&mut self.scope().windows);
        let has_merged = !self.merged.is_empty();
        let keys = group_cols.iter().filter(|_| has_merged);
        let unmerged: Vec<Expr> = keys.map(|(_, e)| self.unmerged(e)).collect();
        let above = Above {
            groups: &group_cols,
            unmerged: &unmerged,
            aggs: &agg_cols,
            calls: &windows.calls,
            produced: &produced,
        };
        for t in targets.iter_mut() {
            t.expr = self
                .regroup(&t.expr, &above)
                .map_err(|u| match direct_of(&u, &directs) {
                    Some(raw) => self.ungrouped(u, &raw),
                    None => match t.source.and_then(|i| raw.target_list.get(i)) {
                        Some(n) => self.ungrouped(u, &[n]),
                        None => self.ungrouped(u, &raw.sort_clause.iter().collect::<Vec<_>>()),
                    },
                })?;
        }
        if let Some(h) = having.as_mut() {
            let raw_having: Vec<&Node> = raw.having_clause.as_deref().into_iter().collect();
            *h = self.regroup(h, &above).map_err(|u| {
                let direct = direct_of(&u, &directs);
                self.ungrouped(u, &direct.unwrap_or(raw_having))
            })?;
        }
        let mut keys = Vec::with_capacity(windows.keys.len());
        for k in &windows.keys {
            let key = self.regroup(k, &above);
            keys.push(key.map_err(|u| self.ungrouped(u, &windows.written()))?);
        }
        let mut calls = windows.calls.clone();
        for e in calls.iter_mut().flat_map(|(_, c)| c.exprs_mut()) {
            *e = self
                .regroup(e, &above)
                .map_err(|u| self.ungrouped(u, &[]))?;
        }
        (windows.keys, windows.calls) = (keys, calls);
        self.scope().windows = windows;
        for i in 0..agg_cols.len() {
            for k in 0..agg_cols[i].1.direct.len() {
                let e = &agg_cols[i].1.direct[k];
                let above = Above {
                    groups: &group_cols,
                    unmerged: &unmerged,
                    aggs: &agg_cols,
                    calls: &[],
                    produced: &produced,
                };
                let e = self.regroup(e, &above);
                agg_cols[i].1.direct[k] = e.map_err(|u| self.ungrouped(u, &[]))?;
            }
        }
        let mut keys: Vec<&mut Expr> = group_cols.iter_mut().map(|(_, e)| e).collect();
        let input = self.expand_sets(input, &mut keys);
        Ok(Rel::Aggregate {
            input: Box::new(input),
            groups: group_cols,
            aggs: agg_cols,
        })
    }

    /// Notes the primary keys but for which one of `targets` or `having` could not read a column `beside`
    /// those that are grouped by.
    fn note_grouped(
        &mut self,
        input: &Rel,
        beside: &[(ColId, Expr)],
        targets: &[Target],
        having: Option<&Expr>,
    ) {
        if self.named.is_none() || beside.is_empty() {
            return;
        }
        let mut read = Vec::new();
        for e in targets.iter().map(|t| &t.expr).chain(having) {
            e.visit(&mut |e| {
                if let Expr::Col { id, .. } = e {
                    read.extend(beside.iter().map(|(c, _)| *c).find(|c| c == id));
                }
            });
        }
        let mut keys = Vec::new();
        input.walk(&mut |r| {
            if let Rel::Scan { table, cols } = r
                && cols.iter().any(|c| read.contains(c))
            {
                keys.push(table.id);
            }
        });
        keys.into_iter().for_each(|t| self.note_key(t));
    }

    /// Rewrites an expression over the aggregate's output: a grouped expression becomes its
    /// column, an aggregate its column; any other column of this level is an error.
    fn regroup(&self, e: &Expr, above: &Above<'_>) -> Result<Expr, Ungrouped> {
        let (groups, produced) = (above.groups, above.produced);
        if let Some((id, g)) = groups.iter().find(|(_, g)| self.same(g, e)) {
            return Ok(Expr::Col {
                id: *id,
                ty: g.ty(),
            });
        }
        if !above.unmerged.is_empty() {
            let whole = self.reads_merged(e).then(|| self.unmerged(e));
            let whole = whole.as_ref().unwrap_or(e);
            let i = above.unmerged.iter().position(|g| self.same(g, whole));
            if let Some((id, g)) = i.map(|i| &groups[i]) {
                return Ok(Expr::Col {
                    id: *id,
                    ty: g.ty(),
                });
            }
        }
        match e {
            Expr::Agg { index, ty } => {
                let (id, call) = &above.aggs[*index];
                for d in &call.direct {
                    self.regroup(d, above).map_err(|u| match u {
                        Ungrouped::Column(id) => Ungrouped::Direct(id, *index),
                        u => u,
                    })?;
                }
                Ok(Expr::Col { id: *id, ty: *ty })
            }
            // What it holds is rewritten by itself.
            Expr::Window { index, .. } => {
                for part in above.calls[*index].1.exprs() {
                    self.regroup(part, above)?;
                }
                Ok(e.clone())
            }
            Expr::Col { id, .. } if produced.contains(id) => match self.merged_of(*id) {
                Some(of) => self
                    .regroup(&self.unmerged(of), above)
                    .map_err(|u| match u {
                        Ungrouped::Column(id) => Ungrouped::Merged(id),
                        u => u,
                    }),
                None => Err(Ungrouped::Column(*id)),
            },
            _ => {
                let mut out = e.clone();
                if let Expr::Subquery {
                    correlated: true,
                    rel,
                    ..
                } = &mut out
                {
                    remap_rel(rel, groups, &self.merged);
                    let mut free = Vec::new();
                    rel.free_columns(&mut free);
                    if let Some(id) = free.iter().find(|id| produced.contains(id)) {
                        return Err(Ungrouped::Outer(*id));
                    }
                }
                let mut kids = Vec::new();
                for c in e.children() {
                    kids.push(self.regroup(c, above).map_err(|u| match (u, e) {
                        (
                            Ungrouped::Column(_),
                            Expr::Array {
                                form:
                                    ArrayForm::Row {
                                        whole: Some(of), ..
                                    },
                                ..
                            },
                        ) if !of.is_empty() => Ungrouped::Whole(of.clone()),
                        (u, _) => u,
                    })?);
                }
                for (slot, k) in out.children_mut().into_iter().zip(kids) {
                    *slot = k;
                }
                Ok(out)
            }
        }
    }

    /// What the column `id` is made of, if it is a merged one of a join.
    fn merged_of(&self, id: ColId) -> Option<&Expr> {
        // Their ids grow.
        let at = self.merged.binary_search_by_key(&id, |(m, _)| *m).ok()?;
        Some(&self.merged[at].1)
    }

    /// Whether `e` reads a merged column.
    fn reads_merged(&self, e: &Expr) -> bool {
        match e {
            Expr::Col { id, .. } => self.merged_of(*id).is_some(),
            e => e.children().into_iter().any(|c| self.reads_merged(c)),
        }
    }

    /// `e` with what merged columns are made of in their place (`flatten_join_alias_vars`).
    fn unmerged(&self, e: &Expr) -> Expr {
        if let Expr::Col { id, .. } = e
            && let Some(of) = self.merged_of(*id)
        {
            return self.unmerged(of);
        }
        let mut e = e.clone();
        e.children_mut()
            .into_iter()
            .for_each(|c| *c = self.unmerged(c));
        e
    }

    /// Postgres's grouping error for `u`, at the leftmost reference to its column in `raw`.
    fn ungrouped(&self, u: Ungrouped, raw: &[&Node]) -> SqlError {
        if let Ungrouped::Whole(of) = &u {
            let named = |c: &ColumnRef| c.fields.iter().find_map(super::string) == Some(&**of);
            let places = raw.iter().flat_map(|n| within(n)).filter_map(|n| match n {
                NodeRef::ColumnRef(c) if named(c) => Some(c.location),
                _ => None,
            });
            let message = format!(
                "column \"{of}.*\" must appear in the GROUP BY clause or be used in an aggregate function"
            );
            let at = places.min().unwrap_or(-1);
            return self.err_at(SqlState::GROUPING_ERROR, message, at);
        }
        let (Ungrouped::Column(id)
        | Ungrouped::Merged(id)
        | Ungrouped::Outer(id)
        | Ungrouped::Direct(id, _)) = u
        else {
            return SqlError::internal("a whole row is told of above");
        };
        let (rel, col) = self.names.get(id);
        let message = match u {
            Ungrouped::Column(_)
            | Ungrouped::Merged(_)
            | Ungrouped::Direct(..)
            | Ungrouped::Whole(_) => format!(
                "column \"{rel}.{col}\" must appear in the GROUP BY clause or be used in an aggregate function"
            ),
            Ungrouped::Outer(_) => {
                format!("subquery uses ungrouped column \"{rel}.{col}\" from outer query")
            }
        };
        // A column of this query is not one a subquery reads under the same name, nor the other way
        // round.
        let is_outer = matches!(u, Ungrouped::Outer(_));
        let nested: Vec<i32> = raw
            .iter()
            .flat_map(|n| within(n))
            .filter_map(|n| match n {
                NodeRef::SubLink(s) => s.subselect.as_deref(),
                _ => None,
            })
            .flat_map(within)
            .filter_map(|n| match n {
                NodeRef::ColumnRef(c) => Some(c.location),
                _ => None,
            })
            .collect();
        // By its table's name, else by the column's alone: a join alias names the join, and
        // the message names the table.
        let find = |by_rel: bool| {
            raw.iter()
                .flat_map(|n| within(n))
                .filter_map(|n| match n {
                    NodeRef::ColumnRef(c)
                        if (refers_to(c, by_rel.then_some(rel), col) || is_star(c))
                            && nested.contains(&c.location) == is_outer =>
                    {
                        Some(c.location)
                    }
                    _ => None,
                })
                .min()
        };
        let at = find(true)
            .or_else(|| find(false))
            .filter(|_| !matches!(u, Ungrouped::Merged(_)))
            .unwrap_or(-1);
        let e = self.err_at(SqlState::GROUPING_ERROR, message, at);
        match u {
            Ungrouped::Direct(..) => e.with_detail(
                "Direct arguments of an ordered-set aggregate must use only grouped columns.",
            ),
            _ => e,
        }
    }
}

/// Inside a correlated subquery of an aggregated query, columns of it that are grouped by read the
/// group's column. Other expressions there are not looked for (`check_ungrouped_columns_walker`).
fn remap_outer(e: &mut Expr, groups: &[(ColId, Expr)], merged: &[(ColId, Expr)]) {
    if let Expr::Col { id, ty } = e {
        let is = |x: &Expr| matches!(x, Expr::Col { id: of, .. } if of == id);
        if let Some((g, _)) = groups.iter().find(|(_, x)| is(x)) {
            *e = Expr::Col { id: *g, ty: *ty };
        } else if let Some((_, of)) = merged.iter().find(|(m, _)| m == id) {
            *e = of.clone();
            remap_outer(e, groups, merged);
        }
        return;
    }
    if let Expr::Subquery { rel, .. } = e {
        remap_rel(rel, groups, merged);
    }
    for c in e.children_mut() {
        remap_outer(c, groups, merged);
    }
}

fn remap_rel(r: &mut Rel, groups: &[(ColId, Expr)], merged: &[(ColId, Expr)]) {
    r.each_expr_mut(|e| remap_outer(e, groups, merged));
    r.inputs_mut().for_each(|i| remap_rel(i, groups, merged));
}
