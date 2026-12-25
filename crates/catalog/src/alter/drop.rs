//! `DROP COLUMN` and `DROP CONSTRAINT`.

use pscale_exec::func::quote_ident;
use pscale_sql::utility::check_reads;
use pscale_sql::{Needed, SqlError, SqlState};

use super::{Change, no_constraint};
use crate::Error;
use crate::define::{Notice, error};
use crate::depend::{Dependent, Target, index_called, shown};
use crate::snapshot::Table;
use crate::stored::corrupt;
use crate::view::part_of;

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
        let (own, name) = (&*table.def, &table.def.columns[at].name);
        let on = shown(self.by.path, &own.schema, &own.name);
        let dropped = [format!("column {name} of table {on}")];
        self.let_go_by(table, at, cascade, &dropped).await?;
        // It may have been one of its own foreign keys.
        let mut known = db.table(txn, id).await?;
        if known.rows.primary_key.contains(&at) {
            self.drop_primary_key(&known, cascade).await?;
            known = db.table(txn, id).await?;
        }
        let table = &known;
        let def = &*table.def;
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
        for k in table.foreign.iter().filter(|k| k.columns.contains(&at)) {
            db.forget_foreign(txn, k)?;
            self.out.foreign.retain(|(_, id)| *id != k.id);
        }
        let c = &mut new.columns[at];
        (c.name, c.not_null, c.default) = ("".into(), false, None);
        self.uses(def, &new).await?;
        db.put_column(txn, id, at, &new.columns[at])?;
        db.forget_added(txn, table, at)?;
        self.drop_sequences(at, cascade, Some(dropped.into()))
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

    /// What names, or an index over, column `at` of `table`, which is `dropped`, goes with it.
    async fn let_go_by(
        &mut self,
        table: &Table,
        at: usize,
        cascade: bool,
        dropped: &[String; 1],
    ) -> Result<(), Error> {
        let (db, def, path) = (self.db, &*table.def, self.by.path);
        let key = (table.primary_key_id).zip(table.primary_key_name.as_ref());
        let key = key.filter(|_| table.rows.primary_key.contains(&at));
        let ordered = table.indexes.iter().map(|i| (i.id, &i.name, &i.columns));
        let search = table.searches.iter().map(|i| (i.id, &i.name, &i.columns));
        let over = ordered.chain(search).filter(|(.., c)| c.contains(&at));
        let gone = key.into_iter().chain(over.map(|(id, n, _)| (id, n)));
        let gone: Vec<_> = gone
            .map(|(id, n)| (id, index_called(path, &def.schema, n)))
            .collect();
        let mut of: Vec<Target> = { gone.into_iter() }
            .map(|(id, name)| Target {
                id,
                part: None,
                name,
            })
            .collect();
        of.push(Target {
            id: self.id,
            part: Some(part_of(Needed::Column(at))?),
            name: dropped[0].clone(),
        });
        let mut uses = db.uses_of_parts(self.txn, &of, &[], path).await?;
        uses.iter_mut().for_each(|d| d.through(&dropped[0]));
        // They depend on the column more than on this or that index.
        uses.sort_by_key(Dependent::age);
        db.let_go(self.txn, cascade, dropped, &uses, self.notices)
            .await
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
        if let Some(k) = table.foreign.iter().find(|k| k.name == name) {
            self.out.foreign.retain(|(_, id)| *id != k.id);
            return self.db.forget_foreign(self.txn, k);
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
