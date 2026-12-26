//! `VALUES` lists: `transformValuesClause`.

use pg_query::protobuf::SelectStmt;
use pg_query::protobuf::node::Node as N;

use super::{Binder, Clause, OutputColumn, inner, location};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{Expr, Rel, SortKey, Value};

use super::drawn::Around;
use super::target::Target;

impl Binder<'_> {
    /// `VALUES (...), (...)`.
    pub(crate) fn values(&mut self, s: &SelectStmt) -> SqlResult<(Rel, Vec<OutputColumn>)> {
        if let Some(N::LockingClause(l)) = s.locking_clause.first().and_then(inner) {
            let what = super::locks::lock_name(l.strength);
            let e = format!("{what} cannot be applied to VALUES");
            return Err(SqlError::new(SqlState::FEATURE_NOT_SUPPORTED, e));
        }
        let saved = self.clause;
        self.clause = Clause::Values;
        let mut rows: Vec<Vec<Expr>> = Vec::with_capacity(s.values_lists.len());
        let mut nodes: Vec<Vec<i32>> = Vec::with_capacity(s.values_lists.len());
        for l in &s.values_lists {
            let Some(N::List(items)) = inner(l) else {
                continue;
            };
            let mut row = Vec::with_capacity(items.items.len());
            let mut at = Vec::with_capacity(items.items.len());
            for i in &items.items {
                if matches!(inner(i), Some(N::SetToDefault(_))) {
                    return Err(self.err_at(
                        SqlState::SYNTAX_ERROR,
                        "DEFAULT is not allowed in this context",
                        location(i),
                    ));
                }
                match self.star(Some(i), 0)? {
                    Some(all) => row.extend(all.into_iter().map(|t| t.expr)),
                    None => row.push(self.expr(i)?),
                }
                at.resize(row.len(), location(i));
            }
            if let Some(first) = rows.first()
                && first.len() != row.len()
            {
                return Err(self.err_at(
                    SqlState::SYNTAX_ERROR,
                    "VALUES lists must all be the same length",
                    items.items.first().map_or(-1, location),
                ));
            }
            rows.push(row);
            nodes.push(at);
        }
        self.clause = saved;
        let width = rows.first().map_or(0, Vec::len);
        let mut cols = Vec::with_capacity(width);
        for c in 0..width {
            let column: Vec<Expr> = rows.iter().map(|r| r[c].clone()).collect();
            let locs: Vec<i32> = nodes.iter().map(|n| n[c]).collect();
            let ty = self.common_type(&column, &locs, "VALUES")?;
            for (r, row) in rows.iter_mut().enumerate() {
                let e = std::mem::replace(
                    &mut row[c],
                    Expr::Const {
                        value: Value::Null,
                        ty,
                        slot: None,
                    },
                );
                let mut v = self.coerce_all(vec![e], ty, &[nodes[r][c]], "VALUES")?;
                row[c] = v.remove(0);
            }
            let id = self.new_col("*VALUES*", &format!("column{}", c + 1));
            cols.push((id, ty));
        }
        let output: Vec<OutputColumn> = cols
            .iter()
            .enumerate()
            .map(|(i, (id, ty))| OutputColumn {
                name: format!("column{}", i + 1),
                ty: *ty,
                id: *id,
            })
            .collect();
        let drawn = self.drawing.is_some().then(|| rows.clone());
        let mut rel = Rel::Values { rows, cols };
        // ORDER BY and LIMIT over VALUES.
        let mut targets: Vec<Target> = output
            .iter()
            .map(|c| Target {
                expr: Expr::Col { id: c.id, ty: c.ty },
                name: c.name.clone(),
                junk: false,
                window: None,
                agg: None,
                source: None,
            })
            .collect();
        self.scope().items.push(super::Item {
            name: Some("*VALUES*".to_string()),
            table: None,
            schema: None,
            table_schema: None,
            cols: output
                .iter()
                .map(|c| super::ScopeCol {
                    name: c.name.as_str().into(),
                    id: c.id,
                    ty: c.ty,
                })
                .collect(),
            rel_visible: true,
            scalar: false,
            cols_visible: true,
            join: false,
            whole: super::Whole::default(),
        });
        let order = self.sort_clause(&s.sort_clause, &mut targets)?;
        if targets.len() > output.len() {
            return Err(SqlError::unsupported("ORDER BY expressions over VALUES"));
        }
        if !order.is_empty() {
            rel = Rel::Sort {
                input: Box::new(rel),
                keys: order
                    .iter()
                    .map(|(i, d, nf, _)| SortKey {
                        expr: targets[*i].expr.clone(),
                        descending: *d,
                        nulls_first: *nf,
                    })
                    .collect(),
            };
        }
        let offset = self.limit_arg(s.limit_offset.as_deref(), "OFFSET")?;
        let limit = self.limit_arg(s.limit_count.as_deref(), "LIMIT")?;
        let around = Around {
            order: &order,
            offset: offset.as_ref(),
            limit: limit.as_ref(),
            locks: Vec::new(),
        };
        self.draw_values(drawn, &output, &around);
        if limit.is_some() || offset.is_some() {
            rel = Rel::Limit {
                input: Box::new(rel),
                limit,
                offset,
            };
        }
        self.bare.clear();
        self.written = vec![-1; output.len()];
        Ok((rel, output))
    }
}
