//! `UPDATE` and `DELETE` (`transformUpdateStmt`, `transformDeleteStmt`).

use std::sync::Arc;

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{DeleteStmt, Node, UpdateStmt};

use super::assign::{Target, after};
use super::{Binder, Clause, Statement, inner, location};
use crate::catalog::TableDef;
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{ColId, Expr, JoinKind, Rel};

impl Binder<'_> {
    /// The rows of `table`, beside each those of `from` that `cond` holds for. The planner takes
    /// this form apart again (`plan::joined`).
    fn rows_to_write(
        &mut self,
        (table, ids): (&Arc<TableDef>, &[ColId]),
        from: Option<Rel>,
        cond: Option<&Node>,
    ) -> SqlResult<Rel> {
        self.clause = Clause::Where;
        let pred = match cond {
            Some(w) => {
                let e = self.expr(w)?;
                Some(self.coerce_boolean(e, "WHERE", location(w))?)
            }
            None => None,
        };
        self.clause = Clause::Other;
        let mut source = Rel::Scan {
            table: Arc::clone(table),
            cols: ids.to_vec(),
        };
        if let Some(from) = from {
            source = Rel::Join {
                kind: JoinKind::Inner,
                left: Box::new(source),
                right: Box::new(from),
                on: None,
            };
        }
        if let Some(pred) = pred {
            source = Rel::Filter {
                input: Box::new(source),
                pred,
            };
        }
        Ok(source)
    }

    /// `transformUpdateTargetList`: the columns that `list` sets, and to what, `ids` being those of the
    /// row before.
    pub(super) fn assignments(
        &mut self,
        (table, ids, alias): (&TableDef, &[ColId], &str),
        list: &[Node],
    ) -> SqlResult<Vec<(usize, Expr)>> {
        let mut assignments: Vec<(usize, Expr)> = Vec::new();
        let mut given = Vec::new();
        self.clause = Clause::UpdateSet;
        for n in list {
            let Some(N::ResTarget(r)) = inner(n) else {
                continue;
            };
            // `(a, b) = ROW(x, y)` is a = x, b = y (transformMultiAssignRef); a sub-SELECT
            // source is refused.
            let mut val_node = r.val.as_deref();
            if let Some(N::MultiAssignRef(m)) = r.val.as_deref().and_then(inner) {
                match m.source.as_deref().and_then(inner) {
                    Some(N::RowExpr(row)) => {
                        let star = row.args.iter().any(|a| {
                            matches!(inner(a), Some(N::ColumnRef(c))
                                if c.fields.iter().any(|f| matches!(inner(f), Some(N::AStar(_)))))
                        });
                        if star {
                            return Err(SqlError::unsupported("whole-row references"));
                        }
                        if m.colno == 1 && row.args.len() != m.ncolumns as usize {
                            return Err(self.err_at(
                                SqlState::SYNTAX_ERROR,
                                "number of columns does not match number of values",
                                row.location,
                            ));
                        }
                        val_node = row.args.get(m.colno as usize - 1);
                    }
                    Some(N::SubLink(_)) => {
                        return Err(SqlError::unsupported("multiple-column assignment"));
                    }
                    _ => {
                        let loc = m.source.as_deref().map_or(-1, location);
                        return Err(self.err_at(
                            SqlState::FEATURE_NOT_SUPPORTED,
                            "source for a multiple-column UPDATE item must be a sub-SELECT or ROW() expression",
                            loc,
                        ));
                    }
                }
            }
            let Some(col) = table.columns.iter().position(|c| *c.name == *r.name) else {
                let e = self.err_at(
                    SqlState::UNDEFINED_COLUMN,
                    format!(
                        "column \"{}\" of relation \"{}\" does not exist",
                        r.name, table.name
                    ),
                    r.location,
                );
                return Err(if !r.indirection.is_empty() && r.name == alias {
                    e.with_hint("SET target columns cannot be qualified with the relation name.")
                } else {
                    e
                });
            };
            let to = Target {
                col,
                at: r.location,
                part: &r.indirection,
            };
            let empty = Node::default();
            let val = val_node.unwrap_or(&empty);
            let e = if matches!(inner(val), Some(N::SetToDefault(_))) {
                self.default_of_part(to)?;
                self.default_value(table, col)?
            } else {
                given.push(col);
                let e = self.expr(val)?;
                let ty = table.columns[col].ty;
                let base = Expr::Col { id: ids[col], ty };
                self.assign_to(table, to, (base, to.at), e, location(val))?
            };
            match assignments.iter_mut().find(|(c, _)| *c == col) {
                Some((_, prior)) => {
                    let first = std::mem::replace(prior, Expr::And(Vec::new()));
                    *prior = after(first, e, &r.name)?;
                }
                None => assignments.push((col, e)),
            }
        }
        self.set_given(table, given.into_iter());
        Ok(assignments)
    }

    /// `UPDATE`.
    pub(crate) fn update(&mut self, s: &UpdateStmt) -> SqlResult<Statement> {
        self.scopes.push(super::Scope::default());
        self.with_clause(s.with_clause.as_ref())?;
        let (table, ids, alias, unaliased) = self.target(s.relation.as_ref())?;
        self.scope().items = vec![Self::table_item(&table, &ids, &alias, unaliased)];
        let from = self.bind_from(&s.from_clause)?;
        let mut source = self.rows_to_write((&table, &ids), from, s.where_clause.as_deref())?;
        // RETURNING sees the new row.
        let row: Vec<ColId> = table
            .columns
            .iter()
            .map(|c| self.new_col(&alias, &c.name.clone()))
            .collect();
        let old = std::mem::replace(
            &mut self.scope().items[0],
            Self::table_item(&table, &row, &alias, unaliased),
        );
        let mut returning = self.returning(&s.returning_list)?;
        self.scope().items[0] = old;
        // Last of all, as Postgres reports the first of several errors.
        let mut assignments = self.assignments((&table, &ids, &alias), &s.target_list)?;
        let exprs = assignments.iter_mut().map(|(_, e)| e);
        let exprs = exprs.chain(returning.iter_mut().map(|(_, e)| e)).collect();
        self.with_over(vec![&mut source], exprs);
        self.scopes.pop();
        let check = self.checks(&table, &row)?;
        Ok(Statement::Update {
            table,
            source,
            cols: ids,
            assignments,
            returning,
            row,
            check,
        })
    }

    /// `DELETE`.
    pub(crate) fn delete(&mut self, s: &DeleteStmt) -> SqlResult<Statement> {
        self.scopes.push(super::Scope::default());
        self.with_clause(s.with_clause.as_ref())?;
        let (table, ids, alias, unaliased) = self.target(s.relation.as_ref())?;
        self.scope().items = vec![Self::table_item(&table, &ids, &alias, unaliased)];
        let from = self.bind_from(&s.using_clause)?;
        let mut source = self.rows_to_write((&table, &ids), from, s.where_clause.as_deref())?;
        let mut returning = self.returning(&s.returning_list)?;
        let exprs = returning.iter_mut().map(|(_, e)| e).collect();
        self.with_over(vec![&mut source], exprs);
        self.scopes.pop();
        Ok(Statement::Delete {
            table,
            source,
            cols: ids,
            returning,
        })
    }
}
