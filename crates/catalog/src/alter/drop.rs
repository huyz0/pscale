//! `DROP COLUMN` and `DROP CONSTRAINT`.

use pscale_exec::func::quote_ident;
use pscale_sql::utility::check_reads;
use pscale_sql::{SqlError, SqlState};

use super::{Change, no_constraint};
use crate::Error;
use crate::define::{Notice, error};
use crate::depend::{index_called, shown};
use crate::snapshot::Table;
use crate::stored::corrupt;

impl Change<'_> {
    /// `ATExecDropColumn`: its place stays, without a name, and so do its values in the rows there
    /// are. The constraints and indexes that it is a part of go with it, and the sequences it owns.
    pub(super) async fn drop_column(
        &mut self,
        table: &Table,
        at: usize,
        cascade: bool,
    ) -> Result<(), Error> {
        let (db, txn, id) = (self.db, self.txn, self.id);
        let without_key;
        let table = match table.rows.primary_key.contains(&at) {
            true => {
                self.drop_primary_key(table, cascade).await?;
                without_key = db.table(txn, id).await?;
                &without_key
            }
            false => table,
        };
        let (def, name) = (&*table.def, &table.def.columns[at].name);
        if def.columns.iter().filter(|c| !c.is_hidden()).count() == 1 {
            return Err(SqlError::unsupported("a table without columns").into());
        }
        let mut new = def.clone();
        let mut kept = Vec::with_capacity(def.checks.len());
        for c in &def.checks {
            match check_reads(c, def)?.contains(&at) {
                true => txn.write(&self.check_key(c)?, None)?,
                false => kept.push(c.clone()),
            }
        }
        new.checks = kept;
        let c = &mut new.columns[at];
        (c.name, c.not_null, c.default) = ("".into(), false, None);
        self.uses(def, &new).await?;
        db.put_column(txn, id, at, &new.columns[at])?;
        db.forget_added(txn, table, at)?;
        let on = shown(self.by.path, &def.schema, &def.name);
        let dropped = vec![format!("column {name} of table {on}")];
        let ordered = table.indexes.iter().map(|i| (i.id, &i.name, &i.columns));
        let search = table.searches.iter().map(|i| (i.id, &i.name, &i.columns));
        let gone = ordered.chain(search).filter(|(.., c)| c.contains(&at));
        let gone = gone.map(|(id, n, _)| (id, index_called(self.by.path, &def.schema, n)));
        let gone: Vec<_> = gone.collect();
        self.drop_sequences(at, cascade, Some(dropped), gone)
            .await?;
        for i in table.indexes.iter().filter(|i| i.columns.contains(&at)) {
            self.forget_index(table, (i.id, &i.name)).await?;
        }
        for i in table.searches.iter().filter(|i| i.columns.contains(&at)) {
            db.forget_search(txn, (id, &def.schema), (i.id, &i.name))
                .await?;
        }
        Ok(())
    }

    /// An index goes, also one that was to be made anew.
    async fn forget_index(&mut self, table: &Table, (id, name): (u32, &str)) -> Result<(), Error> {
        self.out.indexes.retain(|i| *i != id);
        self.db.forget_index(self.txn, table, (id, name)).await
    }

    /// `ATExecDropConstraint`.
    pub(super) async fn drop_constraint(
        &mut self,
        table: &Table,
        name: &str,
        if_exists: bool,
        cascade: bool,
    ) -> Result<(), Error> {
        let def = &*table.def;
        if let Some(at) = def.checks.iter().position(|c| c.name == name) {
            let mut new = def.clone();
            let gone = new.checks.remove(at);
            self.uses(def, &new).await?;
            return Ok(self.txn.write(&self.check_key(&gone)?, None)?);
        }
        if table.primary_key_name.as_deref() == Some(name) {
            return self.drop_primary_key(table, cascade).await;
        }
        if table.unique_constraints.contains(name) {
            let index = table.indexes.iter().find(|i| i.name == name);
            let index = index.ok_or_else(corrupt)?;
            let (db, path) = (self.db, self.by.path);
            let of = [(index.id, index_called(path, &def.schema, name))];
            let uses = db.uses_of(self.txn, &of, &[], path).await?;
            let on = shown(path, &def.schema, &def.name);
            let gone = [format!("constraint {} on table {on}", quote_ident(name))];
            db.let_go(self.txn, cascade, &gone, &uses, self.notices)
                .await?;
            return self.forget_index(table, (index.id, name)).await;
        }
        let e = no_constraint(name, def);
        if if_exists {
            self.notices.push(Notice::plain(format!("{e}, skipping")));
            return Ok(());
        }
        Err(error(SqlState::UNDEFINED_OBJECT, e))
    }
}
