//! `ALTER TABLE ... ADD UNIQUE` and `PRIMARY KEY`, and a primary key that goes.

use pscale_exec::func::quote_ident;
use pscale_sql::types::{INT8, SqlType};
use pscale_sql::utility::key_type;
use pscale_sql::{ColumnDef, IndexDef, Needed, SqlState};

use super::Change;
use crate::Error;
use crate::define::{error, exists};
use crate::depend::{Target, index_called, shown};
use crate::snapshot::{Snapshot, Table};
use crate::stored::corrupt;
use crate::view::part_of;

/// The hidden key of a table without a primary key.
pub(crate) fn row_id() -> ColumnDef {
    ColumnDef {
        name: "".into(),
        ty: SqlType::new(INT8),
        not_null: true,
        old_nulls: false,
        default: None,
        identity: None,
        stats: None,
    }
}

impl Change<'_> {
    /// `ATExecAddIndex`: the entries are made here, as `CREATE INDEX` makes them, unless the rows are
    /// still to be written.
    pub(super) async fn add_key(
        &mut self,
        table: &Table,
        primary: bool,
        given: Option<&str>,
        (columns, at): (&[String], i32),
    ) -> Result<(), Error> {
        let (db, txn, def) = (self.db, self.txn, &*table.def);
        let ordinals = self.of.key_columns((columns, at), primary, def)?;
        if primary && !table.has_row_id() {
            let e = format!(
                "multiple primary keys for table \"{}\" are not allowed",
                def.name
            );
            return Err(error(SqlState::INVALID_TABLE_DEFINITION, e));
        }
        for c in &ordinals {
            key_type(def.columns[*c].ty.oid)?;
        }
        let known = match given {
            Some(_) => Snapshot::default(),
            None => Box::pin(Snapshot::newest(txn, db)).await?,
        };
        let taken = |n: &str| match given {
            Some(_) => table.has_constraint(n),
            None => known.has_constraint(&def.schema, n),
        };
        let id = db.take_id()?;
        let names: Vec<&str> = columns.iter().map(|n| &**n).collect();
        let made_up = match primary {
            true => (&*def.name, &[][..], "pkey"),
            false => (&*def.name, &names[..], "key"),
        };
        let name = db
            .claim_index(txn, &def.schema, given, made_up, (id, self.id), &taken)
            .await?;
        let name = name.ok_or_else(|| exists(given.unwrap_or_default()))?;
        if primary {
            return self.key_rows(table, (id, &name), &ordinals).await;
        }
        let index = IndexDef {
            id,
            name,
            columns: ordinals,
            classes: Vec::new(),
            unique: true,
        };
        match self.out.filled.is_empty() && self.out.rewritten.is_none() {
            true => db.build(txn, table, &index, self.by.building()).await?,
            false => self.out.indexes.push(id),
        }
        db.put_index(txn, self.id, &index, true)
    }

    /// The rows of `table`, which has no primary key, are to be stored by one with this id and name.
    async fn key_rows(
        &mut self,
        table: &Table,
        (id, name): (u32, &str),
        columns: &[usize],
    ) -> Result<(), Error> {
        let (db, txn, def) = (self.db, self.txn, &*table.def);
        let hidden = table.row_id().ok_or_else(corrupt)?;
        let mut former = def.columns[hidden].clone();
        (former.not_null, former.ty.typmod) = (false, ColumnDef::FORMER_ROW_ID);
        db.put_column(txn, self.id, hidden, &former)?;
        for at in columns {
            if !def.columns[*at].not_null {
                self.never_null(*at);
                self.put(def, *at, |c| c.not_null = true)?;
            }
        }
        let of = (self.id, &*def.schema, &*def.name);
        let key = (Some(id), Some(name), columns);
        db.put_table(txn, of, def.columns.len(), key)?;
        self.store_anew(table).await
    }

    /// Has the rows and all the entries that name them written by the new key of `table`.
    async fn store_anew(&mut self, table: &Table) -> Result<(), Error> {
        self.rewrite(table, true).await?;
        let table = self.db.table(self.txn, self.id).await?;
        for i in &table.indexes {
            self.rebuild(&table, i).await?;
        }
        Ok(())
    }

    /// The primary key of `table` goes: its rows are stored by a row id from now on.
    pub(super) async fn drop_primary_key(
        &mut self,
        table: &Table,
        cascade: bool,
    ) -> Result<(), Error> {
        let (db, txn, def) = (self.db, self.txn, &*table.def);
        let key = (table.primary_key_id).zip(table.primary_key_name.as_deref());
        let (id, name) = key.ok_or_else(corrupt)?;
        let path = self.by.path;
        let on = shown(path, &def.schema, &def.name);
        let gone = [format!("constraint {} on table {on}", quote_ident(name))];
        let of = [
            Target {
                id,
                part: None,
                name: index_called(path, &def.schema, name),
            },
            // Queries that group by it.
            Target {
                id: self.id,
                part: Some(part_of(Needed::Key)?),
                name: gone[0].clone(),
            },
        ];
        let uses = db.uses_of_parts(txn, &of, &[], path).await?;
        db.let_go(txn, cascade, &gone, &uses, self.notices).await?;
        db.release(txn, &def.schema, name).await?;
        db.mark(txn, id)?;
        // The place of a row id that the table had before, or a new one.
        let width = def.columns.len();
        let former = def.columns.iter().position(ColumnDef::was_row_id);
        let at = former.unwrap_or(width);
        db.put_column(txn, self.id, at, &row_id())?;
        let of = (self.id, &*def.schema, &*def.name);
        db.put_table(txn, of, width.max(at + 1), (None, None, &[at]))?;
        if former.is_none() {
            // The rows, all written anew, have one each.
            db.put_added(txn, self.id, at, None)?;
        }
        self.store_anew(table).await
    }
}
