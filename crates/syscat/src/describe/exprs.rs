//! `pg_get_expr`, and what `pg_attrdef` and `pg_constraint` keep for it.

use std::fmt;
use std::sync::OnceLock;

use pscale_catalog::{Snapshot, Table};
use pscale_exec::divide::Share;
use pscale_exec::error::{ExecError, Result, SqlState};
use pscale_exec::scalar::Style;
use pscale_sql::{CheckDef, SqlError, check_columns, shown_check, shown_default};

use super::{Texts, recorded};
use crate::made::indexes;
use crate::names::Path;

/// What a `pg_node_tree` of a database's own tells: which expression it is, as Postgres's is no text
/// for a reader either. The catalog has the expression.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tree {
    /// The default of a column, by its table and its number.
    Default(u32, i16),
    /// The condition of a `CHECK`, by its table and its own number; no table for one that every
    /// database has.
    Check(u32, u32),
    /// The key of an index that is an expression, likewise.
    Key(u32, u32),
    /// Which rows a partition has.
    Bound(u32),
}

impl fmt::Display for Tree {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Tree::Default(table, column) => write!(f, "{{DEFAULT {table} {column}}}"),
            Tree::Check(table, id) => write!(f, "{{CHECK {table} {id}}}"),
            Tree::Key(table, id) => write!(f, "{{KEY {table} {id}}}"),
            Tree::Bound(table) => write!(f, "{{BOUND {table}}}"),
        }
    }
}

impl Tree {
    fn read(text: &str) -> Option<Tree> {
        let all = text.strip_prefix('{')?.strip_suffix('}')?;
        match all.split(' ').collect::<Vec<_>>()[..] {
            ["DEFAULT", table, column] => {
                Some(Tree::Default(table.parse().ok()?, column.parse().ok()?))
            }
            ["CHECK", table, id] => Some(Tree::Check(table.parse().ok()?, id.parse().ok()?)),
            ["KEY", table, id] => Some(Tree::Key(table.parse().ok()?, id.parse().ok()?)),
            ["BOUND", table] => Some(Tree::Bound(table.parse().ok()?)),
            _ => None,
        }
    }
}

/// What went wrong with an expression of the catalog.
pub(crate) fn inner(e: SqlError) -> ExecError {
    ExecError::new(SqlState::InternalError, e.message)
}

/// An expression without a table was expected.
fn with_columns() -> ExecError {
    let e = "expression contains variables";
    ExecError::new(SqlState::InvalidParameterValue, e)
}

/// The `CHECK` numbered `id`, and its table.
pub(super) fn check_of(catalog: &Snapshot, id: u32) -> Option<(&Table, &CheckDef)> {
    let mut all = catalog.tables();
    all.find_map(|t| Some((&**t, t.def.checks.iter().find(|c| c.id == id)?)))
}

impl Path {
    /// The expression that `tree` tells of, null if it is there no more or there is no relation `of`,
    /// which is 0 for an expression without columns.
    pub(super) fn expression(
        &self,
        tree: &str,
        of: u32,
        style: &Style,
        pretty: bool,
    ) -> Result<Option<String>> {
        let Some(tree) = Tree::read(tree) else {
            // Postgres's own objects have trees here.
            return Err(ExecError::unsupported(
                "pg_get_expr of a built-in object's expression",
            ));
        };
        let Some(seen) = self.directory.seen() else {
            return Ok(None);
        };
        if of != 0 && !self.directory.named_relation(of, &[], |_, _, _| ()) {
            return Ok(None);
        }
        match tree {
            Tree::Default(table, column) => {
                let own = seen.by_id(table).and_then(|t| {
                    let mut all = t.attributes();
                    let found = all.find(|(i, _)| t.attnum(*i) == column);
                    Some(found?.1.clone())
                });
                let of_view = || {
                    let view = seen.view_with(table)?.as_table();
                    view.columns
                        .into_iter()
                        .nth(usize::try_from(column - 1).ok()?)
                };
                match own.or_else(of_view) {
                    Some(c) => shown_default(&c, style, pretty).map_err(inner),
                    None => Ok(None),
                }
            }
            Tree::Check(0, id) => {
                static ALL: OnceLock<Texts> = OnceLock::new();
                let found = recorded(("checks", "expression"), &ALL, id);
                Ok(found.map(str::to_string))
            }
            Tree::Check(table, id) => {
                let found = seen.by_id(table);
                let found =
                    found.and_then(|t| Some((t, t.def.checks.iter().find(|c| c.id == id)?)));
                let Some((t, c)) = found else {
                    return Ok(None);
                };
                if of == 0 && !check_columns(&t.def, c).map_err(inner)?.is_empty() {
                    return Err(with_columns());
                }
                shown_check(&t.def, c, style, pretty)
                    .map(Some)
                    .map_err(inner)
            }
            Tree::Bound(table) => {
                let part = seen.by_id(table).and_then(|t| t.part.as_ref());
                Ok(part.map(|p| {
                    let Share { modulus, remainder } = p.share;
                    format!("FOR VALUES WITH (modulus {modulus}, remainder {remainder})")
                }))
            }
            Tree::Key(table, id) => {
                let found = seen.by_id(table);
                let found = found.and_then(|t| Some((t, indexes(t).find(|i| i.id == id)?)));
                match found.and_then(|(t, i)| i.expression(t, pretty)) {
                    Some(_) if of == 0 => Err(with_columns()),
                    shown => Ok(shown),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tree_is_read_as_it_was_written() {
        for tree in [
            Tree::Default(16_384, 3),
            Tree::Check(16_384, 4_000_000_000),
            Tree::Key(16_384, 16_385),
            Tree::Bound(16_386),
        ] {
            assert_eq!(Tree::read(&tree.to_string()), Some(tree));
        }
        for bad in [
            "",
            "{}",
            "{DEFAULT 1}",
            "{CHECK x}",
            "{CHECK 1",
            "CHECK 1",
            "{CONST 1}",
        ] {
            assert_eq!(Tree::read(bad), None, "{bad}");
        }
    }
}
