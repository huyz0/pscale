//! A new table's defaults and `CHECK` constraints (`AddRelationNewConstraints`).

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{ColumnDef as PgColumn, CreateStmt, Node};
use pscale_exec::scalar::Style;
use pscale_exec::scalar::eval::Env;

use super::super::default::{self, check_text, default_text};
use super::{CreateTable, NewCheck, NewTable, constraint};
use crate::bind::inner;
use crate::catalog::TableDef;
use crate::division::Place;
use crate::error::{SqlError, SqlResult, SqlState};

/// Makes up a name for a `CHECK` that reads the column given alone, or several, unlike the names
/// that the table's checks before it have.
pub type NameCheck<'a> = &'a mut dyn FnMut(Option<&str>, &[NewCheck]) -> String;

/// Whether `e` is of a feature that is not supported here, not of one Postgres refuses.
fn is_refused(e: &SqlError) -> bool {
    e.code == SqlState::FEATURE_NOT_SUPPORTED && e.position.is_none()
}

fn columns(of: &CreateStmt) -> impl Iterator<Item = &PgColumn> {
    of.table_elts.iter().filter_map(|e| match inner(e) {
        Some(N::ColumnDef(d)) => Some(&**d),
        _ => None,
    })
}

/// Whether it has columns of other tables: `INHERITS`, `LIKE` or `OF`.
fn takes_columns(of: &CreateStmt) -> bool {
    let like = |e: &Node| matches!(inner(e), Some(N::TableLikeClause(_)));
    !of.inh_relations.is_empty() || of.of_typename.is_some() || of.table_elts.iter().any(like)
}

impl CreateTable {
    /// Whether its defaults and checks may look for objects by their names, and so in a catalog:
    /// a literal beside a column of names is read as one.
    pub fn may_name_objects(&self) -> bool {
        let of_columns = columns(&self.stmt).flat_map(|c| &c.constraints);
        let all = of_columns.chain(&self.stmt.table_elts);
        let mut exprs = all
            .filter_map(constraint)
            .filter_map(|k| k.raw_expr.as_deref())
            .peekable();
        let has_names = || columns(&self.stmt).any(|c| default::is_name(c.type_name.as_ref()));
        exprs.peek().is_some() && (has_names() || exprs.any(default::may_name_objects))
    }
}

impl NewTable<'_> {
    /// Whether [`settle`](Self::settle) will make up a name.
    pub fn names_checks(&self) -> bool {
        self.conditions.iter().any(|k| k.conname.is_empty())
    }

    /// Gives the columns their defaults and the table its checks, read under the creating session's `DateStyle` and
    /// time, in microseconds since 2000-01-01: `AddRelationNewConstraints`, after the name is known to be free. A feature that is
    /// not supported is refused here, once nothing else is wrong. The table is one of `schema`, and
    /// `name` makes up a check's name.
    pub fn settle(
        &mut self,
        schema: &str,
        style: &Style,
        now: Option<i64>,
        name: NameCheck<'_>,
    ) -> SqlResult<()> {
        let env = &Env {
            style,
            now,
            ..Env::default()
        };
        for (d, col) in columns(self.stmt).zip(&mut self.columns) {
            let Some(e) = default::written(d) else {
                continue;
            };
            match default_text(self.sql, e, col, env) {
                Ok(text) => col.default = text,
                Err(e) if is_refused(&e) => {
                    self.refused.get_or_insert(e);
                }
                Err(e) => return Err(e),
            }
        }
        // A condition may be on columns that are not known here.
        if self.refused.is_none() || !takes_columns(self.stmt) {
            self.settle_checks(schema, env, name)?;
        }
        self.refused.take().map_or(Ok(()), Err)
    }

    fn settle_checks(&mut self, schema: &str, env: &Env<'_>, name: NameCheck<'_>) -> SqlResult<()> {
        if self.conditions.is_empty() {
            return Ok(());
        }
        // What a condition can read: the table as far as it is defined.
        let table = TableDef {
            id: 0,
            schema: schema.to_string(),
            name: self.table.to_string(),
            columns: self.columns.clone(),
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
        };
        for k in std::mem::take(&mut self.conditions) {
            let none = Node::default();
            let condition = k.raw_expr.as_deref().unwrap_or(&none);
            let (expr, reads) = match check_text(self.sql, condition, &table, env) {
                Ok(read) => read,
                Err(e) if is_refused(&e) => {
                    self.refused.get_or_insert(e);
                    continue;
                }
                Err(e) => return Err(e),
            };
            let name = if k.conname.is_empty() {
                let mut reads = reads.iter();
                let one = reads.next().filter(|_| reads.next().is_none());
                name(one.map(|c| &*self.columns[*c].name), &self.checks)
            } else if self.checks.iter().any(|c| c.name == k.conname) {
                return Err(SqlError::new(
                    SqlState::DUPLICATE_OBJECT,
                    format!("check constraint \"{}\" already exists", k.conname),
                ));
            } else {
                k.conname.clone()
            };
            self.checks.push(NewCheck {
                name,
                expr,
                no_inherit: k.is_no_inherit,
            });
        }
        Ok(())
    }
}
