//! Grouping: group keys and aggregates become the aggregate's columns, and Postgres's
//! grouping errors (`check_ungrouped_columns`) for a column read outside them.

use pg_query::NodeRef;
use pg_query::protobuf::{ColumnRef, Node, SelectStmt};

use super::Binder;
use super::target::Target;
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{ColId, Expr, Rel};

/// A column read outside the grouping: in the query itself, or from a correlated subquery.
enum Ungrouped {
    Column(ColId),
    Outer(ColId),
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
        for (c, e) in extra {
            let _ = c;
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
        for t in targets.iter_mut() {
            t.expr = self
                .regroup(&t.expr, &group_cols, &agg_cols, &produced)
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
            *h = self
                .regroup(h, &group_cols, &agg_cols, &produced)
                .map_err(|u| {
                    let direct = direct_of(&u, &directs);
                    self.ungrouped(u, &direct.unwrap_or(raw_having))
                })?;
        }
        for i in 0..agg_cols.len() {
            for k in 0..agg_cols[i].1.direct.len() {
                let e = &agg_cols[i].1.direct[k];
                let e = self.regroup(e, &group_cols, &agg_cols, &produced);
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

    /// Rewrites an expression over the aggregate's output: a grouped expression becomes its
    /// column, an aggregate its column; any other column of this level is an error.
    fn regroup(
        &self,
        e: &Expr,
        groups: &[(ColId, Expr)],
        aggs: &[(ColId, crate::ir::AggCall)],
        produced: &[ColId],
    ) -> Result<Expr, Ungrouped> {
        if let Some((id, g)) = groups.iter().find(|(_, g)| self.same(g, e)) {
            return Ok(Expr::Col {
                id: *id,
                ty: g.ty(),
            });
        }
        match e {
            Expr::Agg { index, ty } => {
                let (id, call) = &aggs[*index];
                for d in &call.direct {
                    self.regroup(d, groups, aggs, produced)
                        .map_err(|u| match u {
                            Ungrouped::Column(id) => Ungrouped::Direct(id, *index),
                            u => u,
                        })?;
                }
                Ok(Expr::Col { id: *id, ty: *ty })
            }
            Expr::Col { id, .. } if produced.contains(id) => Err(Ungrouped::Column(*id)),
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
                    return Err(Ungrouped::Outer(*id));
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

    /// Postgres's grouping error for `u`, at the leftmost reference to its column in `raw`.
    fn ungrouped(&self, u: Ungrouped, raw: &[&Node]) -> SqlError {
        let id = match u {
            Ungrouped::Column(id) | Ungrouped::Outer(id) | Ungrouped::Direct(id, _) => id,
        };
        let (rel, col) = self.names.get(id);
        let message = match u {
            Ungrouped::Column(_) | Ungrouped::Direct(..) => format!(
                "column \"{rel}.{col}\" must appear in the GROUP BY clause or be used in an aggregate function"
            ),
            Ungrouped::Outer(_) => {
                format!("subquery uses ungrouped column \"{rel}.{col}\" from outer query")
            }
        };
        // A column of this query is not one a subquery reads under the same name: references
        // inside sublinks are skipped, unless the error is about a subquery's outer reference.
        let nested: Vec<i32> = match u {
            Ungrouped::Column(_) | Ungrouped::Direct(..) => raw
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
                .collect(),
            Ungrouped::Outer(_) => Vec::new(),
        };
        // By its table's name, else by the column's alone: a join alias names the join, and
        // the message names the table.
        let find = |by_rel: bool| {
            raw.iter()
                .flat_map(|n| within(n))
                .filter_map(|n| match n {
                    NodeRef::ColumnRef(c)
                        if (refers_to(c, by_rel.then_some(rel), col) || is_star(c))
                            && !nested.contains(&c.location) =>
                    {
                        Some(c.location)
                    }
                    _ => None,
                })
                .min()
        };
        let at = find(true)
            .or_else(|| find(false))
            .filter(|_| !self.merged.contains(&id))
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
        Rel::Expand {
            input, sets, on, ..
        } => {
            let args = sets.iter_mut().flat_map(|s| &mut s.args);
            args.chain(on).for_each(|e| remap_outer(e, groups));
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
                a.exprs_mut().for_each(|x| remap_outer(x, groups));
                a.direct.iter_mut().for_each(|x| remap_outer(x, groups));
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
