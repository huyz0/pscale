//! `ADD COLUMN`: the definition of the column, read as one of a new table is.

use pg_query::protobuf::ColumnDef as PgColumn;
use pg_query::protobuf::node::Node as N;

use super::constraint::constraint;
use super::{Action, AlterTable, Expression, Pass};
use crate::bind::inner;
use crate::catalog::{ColumnDef, TableDef};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::utility::default;
use crate::utility::define::{MAX_COLUMNS, NewSequence, Reader};

/// A column to be added, as written.
#[derive(Clone, Debug, PartialEq)]
pub struct WrittenColumn(pub(super) Box<PgColumn>);

/// What `ADD COLUMN` makes.
#[derive(Clone, Debug, PartialEq)]
pub struct AddedColumn {
    /// The column, without its default.
    pub column: ColumnDef,
    /// Its default as written; that of a `serial` column is its sequence.
    pub default: Option<Expression>,
    /// Its sequence.
    pub sequence: Option<NewSequence>,
    /// Its constraints, and when they are made.
    pub constraints: Vec<(Pass, Action)>,
}

impl WrittenColumn {
    /// Its name.
    pub fn name(&self) -> &str {
        &self.0.colname
    }

    /// Whether it has a default or a `CHECK`.
    pub(super) fn has_expressions(&self) -> bool {
        let mut all = self.0.constraints.iter().filter_map(inner);
        all.any(|n| matches!(n, N::Constraint(k) if k.raw_expr.is_some()))
    }
}

impl AlterTable {
    /// Reads a column to be added to `table`, which has none of that name (`transformColumnDefinition`).
    pub fn added_column(&self, w: &WrittenColumn, table: &TableDef) -> SqlResult<AddedColumn> {
        let mut r = Reader::new(&self.sql, &table.name, table.columns.len());
        r.column(&w.0)?;
        let mut constraints: Vec<(Pass, Action)> = Vec::new();
        for (_, k, _) in &r.keys {
            let (pass, action) = constraint(k, &self.sql)?;
            let Action::AddKey {
                primary, name, at, ..
            } = action
            else {
                continue;
            };
            let same = constraints.iter_mut().find_map(|(_, a)| match a {
                Action::AddKey { name, .. } => Some(name),
                _ => None,
            });
            // A key that is there already only lends its name.
            if let Some(known) = same.filter(|_| !primary) {
                *known = known.take().or(name);
                continue;
            }
            let columns = vec![w.name().to_string()];
            let action = Action::AddKey {
                primary,
                name,
                columns,
                at,
            };
            constraints.push((pass, action));
        }
        for k in &r.checks {
            constraints.push(constraint(k, &self.sql)?);
        }
        for new in std::mem::take(&mut r.foreign) {
            constraints.push((Pass::Checks, Action::AddForeign(Box::new(new))));
        }
        if table.columns.len() >= MAX_COLUMNS + hidden_key(table) {
            let e = format!("tables can have at most {MAX_COLUMNS} columns");
            return Err(SqlError::new(SqlState::TOO_MANY_COLUMNS, e));
        }
        if let Some(e) = r.refused {
            return Err(e);
        }
        let column = r.columns.pop();
        let mut column = column.ok_or_else(|| SqlError::internal("no column was read"))?;
        column.default = None;
        Ok(AddedColumn {
            column,
            default: default::written(&w.0).map(|e| Expression(Box::new(e.clone()))),
            sequence: r.sequences.pop(),
            constraints,
        })
    }
}

/// How many columns are or were the row id of a table without a primary key.
fn hidden_key(table: &TableDef) -> usize {
    let key = table.primary_key.iter().flatten();
    let own = key.filter(|c| table.columns[**c].is_hidden()).count();
    own + table.columns.iter().filter(|c| c.was_row_id()).count()
}
