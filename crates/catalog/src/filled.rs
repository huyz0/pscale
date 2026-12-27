//! Tables that a query fills: what `CREATE MATERIALIZED VIEW`, `CREATE TABLE AS` and `REFRESH
//! MATERIALIZED VIEW` do to the catalog. The caller, which has the executor, writes the rows.

use std::collections::BTreeSet;

use pscale_exec::func::quote_ident;
use pscale_sql::utility::{CreateAs, FilledBy, Refresh, is_system_column};
use pscale_sql::{ColumnDef, IndexDef, SqlError, SqlState, ViewDef, ViewOptions};
use pscale_store::Txn;
use pscale_txn::LockMode;

use crate::alter::row_id;
use crate::define::{Notice, error, exists, skipped_existing};
use crate::relations::{Kind, as_table};
use crate::view::{MAX_COLUMNS, path_kept};
use crate::{Database, Error};

/// A materialized view that is to be filled anew.
#[derive(Clone, Debug)]
pub struct Emptied {
    /// Its table.
    pub table: u32,
    /// The view that its rows are of.
    pub view: ViewDef,
    /// Its indexes, which have no entries either.
    pub indexes: Vec<IndexDef>,
    /// Whether that made a new version of the catalog.
    pub changed: bool,
}

/// What is wrong with the names of `columns` (`CheckAttributeNamesTypes`).
fn check_columns(columns: &[ColumnDef]) -> Result<(), Error> {
    if columns.len() > MAX_COLUMNS {
        let e = format!("tables can have at most {MAX_COLUMNS} columns");
        return Err(error(SqlState::TOO_MANY_COLUMNS, e));
    }
    let mut names = BTreeSet::new();
    let twice = { columns.iter().rev() }
        .filter(|c| !names.insert(&*c.name))
        .last();
    if let Some(c) = twice {
        let e = format!("column \"{}\" specified more than once", c.name);
        return Err(error(SqlState::DUPLICATE_COLUMN, e));
    }
    if let Some(c) = columns.iter().find(|c| is_system_column(&c.name)) {
        let e = format!(
            "column name \"{}\" conflicts with a system column name",
            c.name
        );
        return Err(error(SqlState::DUPLICATE_COLUMN, e));
    }
    Ok(())
}

impl Database {
    /// Makes the table that `c` defines and `new`, its query, gives the columns, without rows: its number,
    /// or that there is one of that name and nothing was made.
    pub async fn create_filled(
        &self,
        txn: &Txn,
        c: &CreateAs,
        new: &FilledBy,
        path: &[String],
    ) -> Result<Result<u32, Notice>, Error> {
        let (schema, name) = (
            self.creation_schema(txn, &c.name, path).await?,
            &*c.name.name,
        );
        let id = self.take_id(txn)?;
        let of = as_table(id, c.materialized);
        if !self.claim(txn, &schema, name, id, of).await? {
            return match c.if_not_exists {
                true => {
                    self.give_back(txn, id);
                    Ok(Err(skipped_existing(name)))
                }
                false => Err(exists(name)),
            };
        }
        if let Some(e) = &new.refused {
            return Err(e.clone().into());
        }
        let columns = new.query.columns.iter().map(|c| ColumnDef {
            name: c.name.clone(),
            ty: c.ty,
            not_null: false,
            old_nulls: false,
            default: None,
            identity: None,
            stats: None,
        });
        let mut columns: Vec<ColumnDef> = columns.collect();
        check_columns(&columns)?;
        columns.push(row_id());
        self.put_place(txn, id, (c.lies, false)).await?;
        if c.fills {
            // Its rows are written without a lock of each. Nobody finds the table before this is over here,
            // but it may not be over yet in the other groups: who changes rows there next waits for it.
            for group in self.groups_of(txn, id).await? {
                if group != self.home() {
                    self.lock_table(txn, (id, group), LockMode::Update).await?;
                }
            }
        }
        for (i, c) in columns.iter().enumerate() {
            self.put_column(txn, id, i, c)?;
        }
        let width = columns.len();
        self.put_table(txn, (id, &schema, name), width, (None, None, &[width - 1]))?;
        if c.materialized {
            let view = ViewDef {
                id,
                schema,
                name: name.to_string(),
                query: new.text.clone(),
                search_path: path_kept(path),
                columns: Vec::new(),
                stood_for: Vec::new(),
                options: ViewOptions::default(),
            };
            self.put_made(txn, &view, c.fills)?;
            self.put_query(txn, id, &new.query)?;
        }
        self.bump(txn).await?;
        Ok(Ok(id))
    }

    /// Takes the rows from the materialized view that `r` names, for the caller to give it those of its
    /// query, and the entries of its indexes once they are there. Its lock keeps other definitions
    /// away until `txn` ends; readers go on with the rows that they see.
    pub async fn empty_to_refresh(
        &self,
        txn: &Txn,
        r: &Refresh,
        path: &[String],
    ) -> Result<Emptied, Error> {
        let found = self.find_and_lock(txn, &r.name, path, LockMode::Update);
        let Some(found) = found.await? else {
            return Err(self.undefined(txn, "relation", &r.name).await);
        };
        let table = match found.has_rows() {
            true => Some(self.table(txn, found.id).await?),
            false => None,
        };
        let made = table.as_ref().and_then(|t| Some((t, t.def.made.as_ref()?)));
        let Some((table, made)) = made else {
            return Err(match found.kind() {
                Kind::Table => {
                    let e = format!("\"{}\" is not a materialized view", r.name.name);
                    error(SqlState::FEATURE_NOT_SUPPORTED, e)
                }
                _ => {
                    let e = format!("\"{}\" is not a table or materialized view", r.name.name);
                    error(SqlState::WRONG_OBJECT_TYPE, e)
                }
            });
        };
        if r.concurrently {
            may_be_concurrent(r, made.filled, table.def.indexes.iter(), &made.view)?;
        }
        let mut changed = made.filled != r.fills;
        if changed {
            self.put_made(txn, &made.view, r.fills)?;
        }
        let mut indexes = table.indexes.clone();
        if !self.delete_few(txn, table).await? {
            self.take_away(txn, table)?;
            self.rows_anew(txn, table, usize::MAX, path).await?;
            for i in &mut indexes {
                i.id = self.index_anew(txn, table, i, path).await?;
            }
            self.fence(txn, (found.id, table.group)).await?;
            changed = true;
        }
        if changed {
            self.bump(txn).await?;
        }
        Ok(Emptied {
            table: found.id,
            view: made.view.clone(),
            indexes,
            changed,
        })
    }
}

/// What `CONCURRENTLY` asks for: here nobody waits for a refresh without it either.
fn may_be_concurrent<'a>(
    r: &Refresh,
    filled: bool,
    mut indexes: impl Iterator<Item = &'a IndexDef>,
    view: &ViewDef,
) -> Result<(), Error> {
    if !filled {
        let e = "CONCURRENTLY cannot be used when the materialized view is not populated";
        return Err(error(SqlState::FEATURE_NOT_SUPPORTED, e.into()));
    }
    if !r.fills {
        let e = "CONCURRENTLY and WITH NO DATA options cannot be used together";
        return Err(error(SqlState::SYNTAX_ERROR, e.into()));
    }
    if indexes.any(|i| i.unique) {
        return Ok(());
    }
    let name = [&view.schema, &view.name].map(|n| quote_ident(n));
    let e = format!(
        "cannot refresh materialized view \"{}\" concurrently",
        name.join(".")
    );
    let hint = "Create a unique index with no WHERE clause on one or more columns of the materialized view.";
    Err(SqlError::new(SqlState::OBJECT_NOT_IN_PREREQUISITE_STATE, e)
        .with_hint(hint)
        .into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_has_at_most_so_many_columns() {
        let named = |n: usize| -> Vec<ColumnDef> {
            let column = |i| ColumnDef {
                name: format!("c{i}").into(),
                ..row_id()
            };
            (0..n).map(column).collect()
        };
        assert!(check_columns(&named(MAX_COLUMNS)).is_ok());
        let e = check_columns(&named(MAX_COLUMNS + 1)).unwrap_err();
        let e = format!("{e:?}");
        assert!(e.contains("tables can have at most 1600 columns"), "{e}");
        let mut twice = named(3);
        twice[2].name = "c0".into();
        let e = format!("{:?}", check_columns(&twice).unwrap_err());
        assert!(e.contains("c0"), "{e}");
    }
}
