//! A table that is attached stores its rows as its parent does from then on, since one plan reads all partitions
//! (decision OQ-102). Most do already. One that had columns dropped that the parent never had, say, or that lacks
//! the primary key, gets the parent's columns, hidden ones and all, and its rows are written anew.

use pscale_sql::ColumnDef;
use pscale_sql::foreign::ForeignKey;

use super::*;
use crate::alter::Asker;
use crate::stored::COLUMNS;

/// For each column of `of` the one of `table` whose values it has: none for one that nobody sees, but for the
/// row id.
pub(super) fn map(of: &Table, table: &Table) -> Vec<Option<usize>> {
    let named = |c: &ColumnDef| {
        let mut all = table.def.columns.iter();
        all.position(|o| !o.is_hidden() && o.name == c.name)
    };
    let one = |(at, c): (usize, &ColumnDef)| match c.is_hidden() {
        true => table.row_id().filter(|_| of.row_id() == Some(at)),
        false => named(c),
    };
    of.def.columns.iter().enumerate().map(one).collect()
}

/// Whether the rows of `table` can be read as those of `of`.
pub(super) fn is_same(of: &Table, table: &Table) -> bool {
    let (a, b) = (&of.def.columns, &table.def.columns);
    let same = |(a, b): (&ColumnDef, &ColumnDef)| a.name == b.name && a.ty == b.ty;
    a.len() == b.len()
        && of.rows.primary_key == table.rows.primary_key
        && a.iter().zip(b.iter()).all(same)
}

impl Database {
    /// Gives `table` the columns of `of`, whose values `map` finds, and its primary key: the ids of the indexes
    /// whose entries are to be made once the rows are written.
    pub(super) async fn lay(
        &self,
        txn: &Txn,
        of: &Table,
        table: &Table,
        map: &[Option<usize>],
        by: &Asker<'_>,
    ) -> Result<Vec<u32>, Error> {
        let (id, def) = (table.def.id, &*table.def);
        let new_place = |old: &usize| map.iter().position(|m| *m == Some(*old));
        let moved = |old: &usize| new_place(old).ok_or_else(corrupt);
        let all_moved = |all: &[usize]| all.iter().map(moved).collect::<Result<Vec<_>, _>>();
        let is_moved = |(i, m): (usize, &Option<usize>)| {
            !of.def.columns[i].is_hidden() && m.is_some_and(|m| m != i)
        };
        if map.iter().enumerate().any(is_moved) {
            self.may_move(txn, table, by.path).await?;
        }
        let mut new = TableDef {
            columns: Vec::with_capacity(map.len()),
            ..def.clone()
        };
        for (c, m) in of.def.columns.iter().zip(map) {
            let own = m.map(|m| def.columns[m].clone());
            new.columns.push(own.unwrap_or_else(|| c.clone()));
        }
        self.hold_used(txn, (Some(def), &new), &[], by.seen).await?;
        self.note_uses(txn, def, true)?;
        self.note_uses(txn, &new, false)?;
        for (i, c) in new.columns.iter().enumerate() {
            self.put_column(txn, id, i, c)?;
        }
        for i in new.columns.len()..def.columns.len() {
            let at = Datum::Int4(i32::try_from(i).map_err(|_| corrupt())?);
            txn.write(&COLUMNS.key(self.id(), &[id_datum(id), at])?, None)?;
        }
        let mut key = (table.primary_key_id, table.primary_key_name.clone());
        if key.0.is_none() && of.primary_key_id.is_some() {
            let own = self.take_id(txn)?;
            let made_up = (&*def.name, &[][..], "pkey");
            let ids = (own, id);
            let name = self.claim_index(txn, &def.schema, None, made_up, ids, &|_| false);
            key = (Some(own), name.await?);
        }
        self.put_table(
            txn,
            (id, &def.schema, &def.name),
            new.columns.len(),
            (key.0, key.1.as_deref(), &of.rows.primary_key),
        )?;
        for i in &table.indexes {
            let new = IndexDef {
                columns: all_moved(&i.columns)?,
                ..i.clone()
            };
            self.put_index(txn, id, &new, table.unique_constraints.contains(&i.name))?;
        }
        for k in &table.foreign {
            let new = ForeignKey {
                columns: all_moved(&k.columns)?,
                set: all_moved(&k.set)?,
                ..(**k).clone()
            };
            self.put_foreign(txn, &new, Some(k))?;
        }
        self.rows_anew(txn, table, usize::MAX).await?;
        let mut later = Vec::new();
        if table.has_row_id() != of.has_row_id() {
            // The entries name the rows by their key.
            let table = self.table(txn, id).await?;
            for i in &table.indexes {
                self.index_anew(txn, &table, i).await?;
                later.push(i.id);
            }
        }
        Ok(later)
    }

    /// Refuses to give the columns of `table` other places while something names them by these.
    async fn may_move(&self, txn: &Txn, table: &Table, path: &[String]) -> Result<(), Error> {
        let of: Vec<(u32, String)> = table.called(path).collect();
        let uses = self.uses_of(txn, &of, &[], path).await?;
        let one = Snapshot::load(txn, self, At::Latest, Some(table.def.id), 0).await?;
        let what = match () {
            () if uses.iter().any(|u| u.is_view()) => "a view reads",
            () if !table.searches.is_empty() => "a search index has",
            () if one.sequences().next().is_some() => "a sequence belongs to",
            () if self.has_column_comments(txn, table.def.id).await? => "a comment is on",
            () => return Ok(()),
        };
        let e = "attaching a table that had columns the partitioned table never had, while {} one of its columns";
        Err(SqlError::unsupported(&e.replace("{}", what)).into())
    }
}
