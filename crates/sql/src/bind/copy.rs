//! What `COPY FROM` makes of the rows it reads: whole rows of the table, those that pass its
//! condition.

use std::sync::Arc;

use pg_query::protobuf::node::Node as N;

use super::{Binder, Bound, Clause, Settings, Statement, inner, location, slots};
use crate::catalog::{Catalog, ColumnDef, TableDef};
use crate::division::Place;
use crate::error::{SqlError, SqlResult};
use crate::ir::{ColId, Expr, Form, Rel};
use crate::plan::Sizes;
use crate::plan::program::COPIED_ROWS;
use crate::types::{BOOL, SqlType};
use crate::utility::Part;

/// Rows on their way into a table.
#[derive(Clone, Copy, Debug)]
pub struct CopyFrom<'a> {
    /// The table.
    pub table: &'a Arc<TableDef>,
    /// Its columns that are read, in the order they come.
    pub columns: &'a [usize],
    /// Whether a value may be told to be its column's default: then as many booleans follow the
    /// values, which say so of each.
    pub defaults: bool,
    /// Which rows go into the table.
    pub condition: Option<&'a Part>,
}

impl CopyFrom<'_> {
    /// Whether the rows go into the table as they are read, those columns that are not read being
    /// null. A stored row has its values in the table's order.
    pub fn is_plain(&self) -> bool {
        let all = self.table.columns.iter().enumerate();
        !self.defaults
            && self.table.checks.is_empty()
            && self.condition.is_none()
            && self.columns.is_sorted()
            && all
                .filter(|(i, _)| !self.columns.contains(i))
                .all(|(_, c)| !c.has_default())
    }

    /// The table that the rows read are.
    pub(crate) fn read(&self) -> TableDef {
        let column = |name: Arc<str>, ty| ColumnDef {
            name,
            ty,
            not_null: false,
            default: None,
            identity: None,
            old_nulls: false,
            stats: None,
        };
        let values = self.columns.iter().map(|i| &self.table.columns[*i]);
        let mut columns: Vec<ColumnDef> = values.map(|c| column(c.name.clone(), c.ty)).collect();
        if self.defaults {
            columns.extend(
                self.columns
                    .iter()
                    .map(|_| column("".into(), SqlType::new(BOOL))),
            );
        }
        TableDef {
            id: COPIED_ROWS,
            schema: self.table.schema.clone(),
            name: self.table.name.clone(),
            columns,
            primary_key: None,
            indexes: Vec::new(),
            searches: Vec::new(),
            checks: Vec::new(),
            rows: None,
            short: None,
            heap: 0,
            made: None,
            divided: None,
            place: Place::Home,
        }
    }
}

/// The text before a condition, which makes a statement of it.
const BEFORE: &str = "SELECT ";

/// Binds the `INSERT` of the rows that are read under [`COPIED_ROWS`].
pub(crate) fn copy_from(
    catalog: &dyn Catalog,
    settings: &Settings,
    copy: &CopyFrom<'_>,
) -> SqlResult<Bound> {
    let text = copy.condition.map(|c| format!("{BEFORE}{}", c.text));
    let mut b = Binder::new(catalog, settings, text.as_deref().unwrap_or_default());
    b.no_params = true;
    let bound = b.copy_from(copy);
    let stmt = match (bound, b.pending) {
        (Ok(_), Some(e)) | (Err(e), _) => return Err(placed(e, copy)),
        // The rows are ranked by a table's texts, and these are in none.
        _ if b.ranks => return Err(SqlError::unsupported("<@> in COPY FROM WHERE")),
        (Ok(stmt), None) => stmt,
    };
    Ok(Bound {
        stmt,
        params: Vec::new(),
        next_col: b.next_col,
        sizes: Sizes::default(),
        history: None,
        views: b.views,
    })
}

/// `e` with its place in the whole statement.
fn placed(mut e: SqlError, copy: &CopyFrom<'_>) -> SqlError {
    if let (Some(at), Some(c)) = (&mut e.position, copy.condition) {
        *at = *at + c.before - BEFORE.len() as u32;
    }
    e
}

impl Binder<'_> {
    fn copy_from(&mut self, copy: &CopyFrom<'_>) -> SqlResult<Statement> {
        let table = copy.table;
        self.scopes.push(super::Scope::default());
        let read = Arc::new(copy.read());
        let from: Vec<ColId> = (read.columns.iter())
            .map(|c| self.new_col(&read.name, &c.name))
            .collect();
        let row: Vec<ColId> = (table.columns.iter())
            .map(|c| self.new_col(&table.name, &c.name))
            .collect();
        // Postgres reads the condition first.
        let pred = match copy.condition {
            Some(c) => {
                let item = Self::table_item(table, &row, &table.name, true);
                self.scope().items = vec![item];
                Some(self.copy_condition(c)?)
            }
            None => None,
        };
        let mut exprs = Vec::with_capacity(row.len());
        for (i, (id, c)) in row.iter().zip(&table.columns).enumerate() {
            let value = |at: usize| Expr::Col {
                id: from[at],
                ty: read.columns[at].ty,
            };
            let e = match copy.columns.iter().position(|c| *c == i) {
                None => self.default_value(table, i)?,
                Some(at) if copy.defaults && c.has_default() => Expr::Case {
                    operand: None,
                    whens: vec![(
                        value(copy.columns.len() + at),
                        self.default_value(table, i)?,
                    )],
                    otherwise: Some(Box::new(value(at))),
                    ty: c.ty,
                    form: Form::Plain,
                },
                Some(at) => value(at),
            };
            exprs.push((*id, e));
        }
        self.scopes.pop();
        let check = self.checks(table, &row, Vec::new())?;
        let mut source = Rel::Project {
            input: Box::new(Rel::Scan {
                table: read,
                cols: from,
            }),
            exprs,
        };
        if let Some(pred) = pred {
            source = Rel::Filter {
                input: Box::new(source),
                pred,
            };
        }
        Ok(Statement::Insert {
            conflict: None,
            table: Arc::clone(table),
            source,
            check,
            options: Vec::new(),
            returning: Vec::new(),
            row,
        })
    }

    fn copy_condition(&mut self, condition: &Part) -> SqlResult<Expr> {
        let text = format!("{BEFORE}{}", condition.text);
        let strings = self.settings.standard_conforming_strings;
        let parsed = crate::parse::parse(&text, strings)?;
        let select = match parsed
            .first()
            .and_then(|s| s.stmt.as_deref())
            .and_then(inner)
        {
            Some(N::SelectStmt(s)) => s.target_list.first().and_then(inner),
            _ => None,
        };
        let Some(N::ResTarget(target)) = select else {
            return Err(SqlError::internal("a COPY of no condition"));
        };
        let Some(node) = target.val.as_deref() else {
            return Err(SqlError::internal("a COPY of no condition"));
        };
        self.clause = Clause::CopyWhere;
        let e = self.expr(node)?;
        let mut e = self.coerce_boolean(e, "WHERE", location(node))?;
        self.clause = Clause::Other;
        slots::strip_all_slots(&mut e);
        Ok(e)
    }
}
