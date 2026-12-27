//! `ALTER TABLE ... ADD UNIQUE` and `PRIMARY KEY`, and a primary key that goes.

use std::sync::Arc;

use pscale_exec::func::quote_ident;
use pscale_sql::types::{INT8, SqlType};
use pscale_sql::utility::key_type;
use pscale_sql::{ColumnDef, IndexDef, Needed, SqlError, SqlState};
use pscale_store::Txn;

use super::{AlterTable, Altered, Asker, Change};
use crate::define::{Notice, error, exists};
use crate::depend::{Target, index_called, shown};
use crate::snapshot::Snapshot;
use crate::stored::corrupt;
use crate::table::Table;
use crate::view::part_of;
use crate::{Database, Error};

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

impl Database {
    /// `part` was detached. If its rows still have a key that only its parent said it had, they lose it.
    pub(super) async fn leave_key(
        &self,
        txn: &Txn,
        a: &AlterTable,
        by: Asker<'_>,
        part: Table,
        notices: &mut Vec<Notice>,
    ) -> Result<Vec<Altered>, Error> {
        if part.has_row_id() || part.primary_key_name.is_some() {
            return Ok(Vec::new());
        }
        let found = (part.def.id, Some(Arc::new(part)));
        let mut change = Change::new((self, txn), a, by, found.clone(), notices);
        let part = found.1.ok_or_else(corrupt)?;
        change.drop_primary_key(&part, false).await?;
        Ok(vec![change.out])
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
            if table.primary_key_name.is_none() {
                return self.name_key(table, given, &ordinals).await;
            }
            let e = format!(
                "multiple primary keys for table \"{}\" are not allowed",
                def.name
            );
            return Err(error(SqlState::INVALID_TABLE_DEFINITION, e));
        }
        table.may_have_key(&ordinals, primary)?;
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
        let id = db.take_id(txn)?;
        let names: Vec<&str> = columns.iter().map(|n| &**n).collect();
        let made_up = match primary {
            true => (&*def.name, &[][..], "pkey"),
            false => (&*def.name, &names[..], "key"),
        };
        let name = db
            .claim_index(txn, &def.schema, given, made_up, (id, self.id), &taken)
            .await?;
        let name = name.ok_or_else(|| exists(given.unwrap_or_default()))?;
        self.keys.push(id);
        if primary {
            return self.key_rows(table, Some((id, &name)), &ordinals).await;
        }
        let index = IndexDef {
            id,
            name,
            columns: ordinals,
            classes: Vec::new(),
            unique: true,
            moved: 0,
        };
        match self.out.filled.is_empty() && self.out.rewritten.is_none() {
            _ if self.divided => {}
            true => db.build(txn, table, &index, self.by.building()).await?,
            false => self.out.indexes.push(id),
        }
        db.put_index(txn, self.id, &index, true)
    }

    /// `ADD PRIMARY KEY` of a partition whose rows have the key of its parent already.
    async fn name_key(
        &mut self,
        table: &Table,
        given: Option<&str>,
        columns: &[usize],
    ) -> Result<(), Error> {
        let (db, txn, def) = (self.db, self.txn, &*table.def);
        if *columns != table.rows.primary_key {
            let e = "another primary key on a partition than its partitioned table has";
            return Err(SqlError::unsupported(e).into());
        }
        let id = db.take_id(txn)?;
        let made_up = (&*def.name, &[][..], "pkey");
        let ids = (id, self.id);
        let taken = |n: &str| table.has_constraint(n);
        let name = db
            .claim_index(txn, &def.schema, given, made_up, ids, &taken)
            .await?;
        let name = name.ok_or_else(|| exists(given.unwrap_or_default()))?;
        self.keys.push(id);
        let of = (self.id, &*def.schema, &*def.name);
        let key = (Some(id), Some(&*name), columns);
        db.put_table(txn, of, def.columns.len(), key)
    }

    /// The rows of `table`, which has no primary key, are to be stored by one over `columns`: one with this id
    /// and name, or if there are none one that nobody sees.
    pub(super) async fn key_rows(
        &mut self,
        table: &Table,
        named: Option<(u32, &str)>,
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
        let key = (named.map(|n| n.0), named.map(|n| n.1), columns);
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
        if let Some((id, name)) = key {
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
            db.unlink(txn, self.id, id).await?;
            db.release(txn, &def.schema, name).await?;
            db.mark(txn, id)?;
        }
        // The place of a row id that the table had before, or a new one.
        let width = def.columns.len();
        let former = def.columns.iter().position(ColumnDef::was_row_id);
        let at = former.unwrap_or(width);
        db.put_column(txn, self.id, at, &row_id())?;
        let of = (self.id, &*def.schema, &*def.name);
        db.put_table(txn, of, width.max(at + 1), (None, None, &[at]))?;
        if former.is_none() && !self.divided {
            // The rows, all written anew, have one each.
            db.put_added(txn, self.id, at, None)?;
        }
        self.store_anew(table).await
    }
}
