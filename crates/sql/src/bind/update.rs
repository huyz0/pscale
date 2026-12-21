//! `UPDATE` and `DELETE` (`transformUpdateStmt`, `transformDeleteStmt`).

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{DeleteStmt, Node, UpdateStmt};

use super::{Binder, Clause, Statement, inner, location};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{ColId, Expr, Rel};

impl Binder<'_> {
    /// `UPDATE`.
    pub(crate) fn update(&mut self, s: &UpdateStmt) -> SqlResult<Statement> {
        if s.with_clause.is_some() {
            return Err(SqlError::unsupported("WITH"));
        }
        if !s.from_clause.is_empty() {
            return Err(SqlError::unsupported("UPDATE ... FROM"));
        }
        self.scopes.push(super::Scope::default());
        let (table, ids, alias) = self.target(s.relation.as_ref())?;
        self.scope().items = vec![Self::table_item(&table, &ids, &alias)];
        let mut assignments: Vec<(usize, Expr)> = Vec::new();
        self.clause = Clause::UpdateSet;
        for n in &s.target_list {
            let Some(N::ResTarget(r)) = inner(n) else {
                continue;
            };
            if matches!(r.val.as_deref().and_then(inner), Some(N::MultiAssignRef(_))) {
                return Err(SqlError::unsupported("multiple-column assignment"));
            }
            let Some(col) = table.columns.iter().position(|c| c.name == r.name) else {
                return Err(self.err_at(
                    SqlState::UNDEFINED_COLUMN,
                    format!(
                        "column \"{}\" of relation \"{}\" does not exist",
                        r.name, table.name
                    ),
                    r.location,
                ));
            };
            if !r.indirection.is_empty() {
                return Err(SqlError::unsupported(
                    "assignment to subfields and array elements",
                ));
            }
            if assignments.iter().any(|(c, _)| *c == col) {
                // Raised without a position, as transformUpdateTargetList does.
                return Err(SqlError::new(
                    SqlState::SYNTAX_ERROR,
                    format!("multiple assignments to same column \"{}\"", r.name),
                ));
            }
            let empty = Node::default();
            let val = r.val.as_deref().unwrap_or(&empty);
            let e = if matches!(inner(val), Some(N::SetToDefault(_))) {
                self.default_value(&table, col)?
            } else {
                let e = self.expr(val)?;
                let (ty, name) = (table.columns[col].ty, table.columns[col].name.clone());
                self.assign(e, ty, &name, location(val))?
            };
            assignments.push((col, e));
        }
        self.clause = Clause::Where;
        let pred = match s.where_clause.as_deref() {
            Some(w) => {
                let e = self.expr(w)?;
                Some(self.coerce_boolean(e, "WHERE", location(w))?)
            }
            None => None,
        };
        self.clause = Clause::Other;
        let mut source = Rel::Scan {
            table: table.clone(),
            cols: ids.clone(),
        };
        if let Some(p) = pred {
            source = Rel::Filter {
                input: Box::new(source),
                pred: p,
            };
        }
        // RETURNING sees the new row.
        let row: Vec<ColId> = table
            .columns
            .iter()
            .map(|c| self.new_col(&alias, &c.name.clone()))
            .collect();
        self.scope().items = vec![Self::table_item(&table, &row, &alias)];
        let returning = self.returning(&s.returning_list)?;
        self.scopes.pop();
        Ok(Statement::Update {
            table,
            source,
            cols: ids,
            assignments,
            returning,
            row,
        })
    }

    /// `DELETE`.
    pub(crate) fn delete(&mut self, s: &DeleteStmt) -> SqlResult<Statement> {
        if s.with_clause.is_some() {
            return Err(SqlError::unsupported("WITH"));
        }
        if !s.using_clause.is_empty() {
            return Err(SqlError::unsupported("DELETE ... USING"));
        }
        self.scopes.push(super::Scope::default());
        let (table, ids, alias) = self.target(s.relation.as_ref())?;
        self.scope().items = vec![Self::table_item(&table, &ids, &alias)];
        self.clause = Clause::Where;
        let pred = match s.where_clause.as_deref() {
            Some(w) => {
                let e = self.expr(w)?;
                Some(self.coerce_boolean(e, "WHERE", location(w))?)
            }
            None => None,
        };
        self.clause = Clause::Other;
        let mut source = Rel::Scan {
            table: table.clone(),
            cols: ids.clone(),
        };
        if let Some(p) = pred {
            source = Rel::Filter {
                input: Box::new(source),
                pred: p,
            };
        }
        let returning = self.returning(&s.returning_list)?;
        self.scopes.pop();
        Ok(Statement::Delete {
            table,
            source,
            cols: ids,
            returning,
        })
    }
}
