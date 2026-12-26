//! `UPDATE` and `DELETE` (`transformUpdateStmt`, `transformDeleteStmt`).

use std::sync::Arc;

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{DeleteStmt, Node, UpdateStmt};

use super::assign::{Target, after};
use super::route::{Does, Sets};
use super::written::Written;
use super::{Binder, Clause, Statement, inner, location};
use crate::catalog::TableDef;
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{ColId, Expr, JoinKind, Rel};

/// What the list of a `SET` says.
pub(super) struct Assigned {
    pub(super) all: Vec<(usize, Expr)>,
    /// The columns that get something other than their defaults.
    pub(super) given: Vec<usize>,
    /// Each column in the order of the list, and whether only a part of it is set.
    pub(super) sets: Vec<(usize, bool)>,
}

impl Binder<'_> {
    /// `WHERE`.
    fn condition(&mut self, cond: Option<&Node>) -> SqlResult<Option<Expr>> {
        self.clause = Clause::Where;
        let pred = match cond {
            Some(w) => {
                let e = self.expr(w)?;
                Some(self.coerce_boolean(e, "WHERE", location(w))?)
            }
            None => None,
        };
        self.clause = Clause::Other;
        Ok(pred)
    }

    /// The rows of the table, beside each those of `from` that `pred` holds for, and what the views
    /// ask that they are written through. The planner takes this form apart again (`plan::joined`).
    fn rows_to_write(to: &Written, from: Option<Rel>, mut pred: Option<Expr>) -> SqlResult<Rel> {
        let (table, ids) = to.table();
        let mut source = Rel::Scan {
            table: Arc::clone(table),
            cols: ids.to_vec(),
        };
        if let Some(route) = &to.route {
            route.put((&to.ids, ids), pred.iter_mut())?;
            pred = route.condition(pred);
        }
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
    ) -> SqlResult<Assigned> {
        let mut assignments: Vec<(usize, Expr)> = Vec::new();
        let (mut given, mut sets) = (Vec::new(), Vec::new());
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
            let target = Target {
                col,
                at: r.location,
                part: &r.indirection,
            };
            let empty = Node::default();
            let val = val_node.unwrap_or(&empty);
            let e = if matches!(inner(val), Some(N::SetToDefault(_))) {
                self.default_of_part(target)?;
                self.default_value(table, col)?
            } else {
                given.push(col);
                let e = self.expr(val)?;
                let ty = table.columns[col].ty;
                let base = Expr::Col { id: ids[col], ty };
                self.assign_to(table, target, (base, target.at), e, location(val))?
            };
            sets.push((col, !r.indirection.is_empty()));
            match assignments.iter_mut().find(|(c, _)| *c == col) {
                Some((_, prior)) => {
                    let first = std::mem::replace(prior, Expr::And(Vec::new()));
                    *prior = after(first, e, &r.name)?;
                }
                None => assignments.push((col, e)),
            }
        }
        Ok(Assigned {
            all: assignments,
            given,
            sets,
        })
    }

    /// `UPDATE`.
    pub(crate) fn update(&mut self, s: &UpdateStmt) -> SqlResult<Statement> {
        self.scopes.push(super::Scope::default());
        self.with_clause(s.with_clause.as_ref())?;
        let to = self.target(s.relation.as_ref(), Does::Update)?;
        let (table, ids) = (&to.shown, &to.ids);
        self.scope().items = vec![to.item(ids)];
        let from = self.bind_from(&s.from_clause)?;
        let pred = self.condition(s.where_clause.as_deref())?;
        // RETURNING sees the new row.
        let mut row = self.row_of(table, &to.alias);
        let old = std::mem::replace(&mut self.scope().items[0], to.item(&row));
        let mut returning = self.returning(&s.returning_list)?;
        self.scope().items[0] = old;
        // Last of all, as Postgres reports the first of several errors.
        let Assigned {
            all: mut assignments,
            mut given,
            sets,
        } = self.assignments((table, ids, &to.alias), &s.target_list)?;
        if let Some(route) = &to.route {
            let sets = { sets.into_iter() }.map(|(column, part)| Sets {
                column,
                part,
                only_default: false,
            });
            if let Some(e) = route.refuses(vec![(false, sets.collect())]) {
                return Ok(self.refused(e));
            }
            let all = assignments.iter_mut().map(|(_, e)| e);
            route.put((ids, &route.ids), all)?;
            assignments = route.assigned(assignments)?;
            // What a view's column has by default is a value to the table's.
            given = assignments.iter().map(|(c, _)| *c).collect();
            let new = self.row_of(&route.table, &to.alias);
            let all = returning.iter_mut().map(|(_, e)| e);
            route.put((&row, &new), all)?;
            row = new;
        }
        let mut source = Self::rows_to_write(&to, from, pred)?;
        let (table, cols) = to.table();
        self.set_given(table, given.into_iter());
        let exprs = assignments.iter_mut().map(|(_, e)| e);
        let exprs = exprs.chain(returning.iter_mut().map(|(_, e)| e)).collect();
        self.with_over(vec![&mut source], exprs);
        self.scopes.pop();
        let (check, options) = self.tests(&to, &row)?;
        Ok(Statement::Update {
            table: Arc::clone(table),
            source,
            cols: cols.to_vec(),
            assignments,
            returning,
            row,
            check,
            options,
            merge: None,
        })
    }

    /// `DELETE`.
    pub(crate) fn delete(&mut self, s: &DeleteStmt) -> SqlResult<Statement> {
        self.scopes.push(super::Scope::default());
        self.with_clause(s.with_clause.as_ref())?;
        let to = self.target(s.relation.as_ref(), Does::Delete)?;
        self.scope().items = vec![to.item(&to.ids)];
        let from = self.bind_from(&s.using_clause)?;
        let pred = self.condition(s.where_clause.as_deref())?;
        let mut returning = self.returning(&s.returning_list)?;
        if let Some(route) = &to.route {
            if let Some(e) = route.refuses(Vec::new()) {
                return Ok(self.refused(e));
            }
            let all = returning.iter_mut().map(|(_, e)| e);
            route.put((&to.ids, &route.ids), all)?;
        }
        let mut source = Self::rows_to_write(&to, from, pred)?;
        let exprs = returning.iter_mut().map(|(_, e)| e).collect();
        self.with_over(vec![&mut source], exprs);
        self.scopes.pop();
        let (table, cols) = to.table();
        Ok(Statement::Delete {
            table: Arc::clone(table),
            source,
            cols: cols.to_vec(),
            returning,
        })
    }
}
