//! `DROP TABLE` and `DROP INDEX`.

use std::collections::BTreeSet;

use pscale_exec::types::Datum;
use pscale_sql::utility::{Drop, TableName};
use pscale_sql::{IndexDef, SqlError, SqlState};
use pscale_store::{Txn, over};
use pscale_txn::{LockMode, RowOp, RowOps};

use crate::define::{Notice, error};
use crate::depend::{index_called, shown};
use crate::key;
use crate::numbers::OwnNumbers;
use crate::relations::{Kind, Relation};
use crate::schema::undefined_in;
use crate::sequence::called;
use crate::snapshot::Snapshot;
use crate::stored::{
    At, CHECKS, COLUMNS, HEAPS, INDEXES, MATVIEWS, PLACES, SEARCHES, TABLES, UNREADY, corrupt,
    id_datum,
};
use crate::table::Table;
use crate::view::made_called;

use crate::{Database, Error};

/// What an `ALTER ... IF EXISTS` says of a relation that is not there, whatever is missing.
pub(crate) fn skipped(name: &TableName) -> Notice {
    let name = &name.name;
    Notice::plain(format!("relation \"{name}\" does not exist, skipping"))
}

/// The error for `found`, which is not `a` table or whatever a `DROP` is of.
pub(crate) fn unfit(found: &Relation, name: &TableName, a: &str) -> Error {
    let e = format!("\"{}\" is not {a}", name.name);
    SqlError::new(SqlState::WRONG_OBJECT_TYPE, e)
        .with_hint(found.kind().to_drop())
        .into()
}

impl Table {
    /// The numbers of the table, its key and its indexes, with how messages call each.
    pub(crate) fn called(&self, path: &[String]) -> impl Iterator<Item = (u32, String)> {
        let def = &self.def;
        let name = match &def.made {
            Some(m) => made_called(path, &m.view),
            None => format!("table {}", shown(path, &def.schema, &def.name)),
        };
        let key = (self.primary_key_id).zip(self.primary_key_name.as_deref());
        let indexes = self.indexes.iter().map(|i| (i.id, &*i.name));
        let searches = self.searches.iter().map(|i| (i.id, &*i.name));
        let all = key.into_iter().chain(indexes).chain(searches);
        let all = all.map(move |(id, name)| (id, index_called(path, &def.schema, name)));
        std::iter::once((def.id, name)).chain(all)
    }
}

impl Database {
    /// What a `DROP` of a `kind` says of `name` that is not there: a notice, or the error.
    pub(crate) async fn missing(
        &self,
        txn: &Txn,
        kind: &str,
        name: &TableName,
        if_exists: bool,
    ) -> Result<Notice, Error> {
        let known = self.knows_schema(txn, name).await?;
        let schema = name.schema.as_ref().filter(|_| !known);
        if if_exists {
            return Ok(Notice::plain(match schema {
                Some(s) => format!("schema \"{s}\" does not exist, skipping"),
                None => format!("{kind} \"{}\" does not exist, skipping", name.name),
            }));
        }
        Err(match (schema, kind) {
            (None, "index") => {
                let e = format!("index \"{}\" does not exist", name.name);
                error(SqlState::UNDEFINED_OBJECT, e)
            }
            // The message has the name alone, unless its schema is what is missing.
            _ => {
                let schema = schema.cloned();
                let name = TableName {
                    schema,
                    ..name.clone()
                };
                undefined_in(kind, &name, known)
            }
        })
    }

    /// `DROP TABLE`: the names go and the ids stay marked. Nothing reads the rows any more, and the
    /// storage below lets go of them. `notices` are the client's even when it fails.
    pub async fn drop_table(
        &self,
        txn: &Txn,
        d: &Drop,
        path: &[String],
        own: &OwnNumbers,
        notices: &mut Vec<Notice>,
    ) -> Result<(), Error> {
        // Every name is looked up before anything is dropped, as RemoveRelations does.
        let mut drop = BTreeSet::new();
        // A name given twice counts as two in the message.
        let mut dropped = Vec::new();
        for t in &d.names {
            let found = self.find_and_lock(txn, t, path, LockMode::Update).await?;
            match found {
                Some(r) if r.is_table() => {
                    if !drop.insert(r.id) {
                        dropped.push(String::new());
                    }
                }
                Some(other) => return Err(unfit(&other, t, "a table")),
                None => notices.push(self.missing(txn, "table", t, d.if_exists).await?),
            }
        }
        let mut gone: Vec<u32> = drop.iter().copied().collect();
        self.with_parts(txn, &mut gone).await?;
        let mut all = Vec::with_capacity(gone.len());
        let mut of = Vec::new();
        for id in &gone {
            let mut one = Snapshot::load(txn, self, At::Latest, Some(*id), 0).await?;
            if one.sequences().next().is_some() {
                for s in one.sequences() {
                    self.lock_table(txn, (s.id, self.home()), LockMode::Update)
                        .await?;
                }
                // One may have been changed meanwhile.
                one = Snapshot::load(txn, self, At::Latest, Some(*id), 0).await?;
            }
            let sequences: Vec<_> = one.sequences().cloned().collect();
            of.extend(sequences.iter().map(|s| (s.id, called(s, path))));
            let table = one.into_table(*id).ok_or_else(corrupt)?;
            let name = shown(path, &table.def.schema, &table.def.name);
            if drop.contains(id) {
                dropped.push(format!("table {name}"));
            }
            of.extend(table.called(path));
            all.push((table, sequences));
        }
        let uses = self.uses_of(txn, &of, &gone, path).await?;
        self.let_go(txn, d.cascade, &dropped, &uses, notices)
            .await?;
        for (table, sequences) in &all {
            for s in sequences {
                self.remove_sequence(txn, s, own).await?;
            }
            self.drop_one(txn, table).await?;
        }
        if !gone.is_empty() {
            self.bump(txn).await?;
        }
        Ok(())
    }

    /// `DROP INDEX`: the name and the definition go, and the entries as a dropped table's rows do. A
    /// search index's files follow once the bucket is told of the new catalog.
    pub async fn drop_index(
        &self,
        txn: &Txn,
        d: &Drop,
        path: &[String],
        notices: &mut Vec<Notice>,
    ) -> Result<(), Error> {
        let refused = match d.concurrently {
            true if d.names.len() > 1 => Some("dropping multiple objects"),
            true if d.cascade => Some("CASCADE"),
            _ => None,
        };
        if let Some(what) = refused {
            let e = format!("DROP INDEX CONCURRENTLY does not support {what}");
            return Err(error(SqlState::FEATURE_NOT_SUPPORTED, e));
        }
        let mut drop: Vec<(Relation, &str)> = Vec::new();
        for t in &d.names {
            match self
                .find_index_and_lock(txn, t, path, LockMode::Update)
                .await?
            {
                Some(r) if r.kind() == Kind::Index => {
                    if drop.iter().all(|(d, _)| d.id != r.id) {
                        drop.push((r, &t.name));
                    }
                }
                Some(other) => return Err(unfit(&other, t, "an index")),
                None => notices.push(self.missing(txn, "index", t, d.if_exists).await?),
            }
        }
        for one in &drop {
            let table = self.table(txn, one.0.table).await?;
            self.is_whole(txn, &table, (one.0.id, one.1), path).await?;
            Self::is_free(one, &table, path)?;
        }
        let called = |(r, name): &(Relation, &str)| (r.id, index_called(path, &r.schema, name));
        let of: Vec<_> = drop.iter().map(called).collect();
        let uses = self.uses_of(txn, &of, &[], path).await?;
        let gone: Vec<String> = of.into_iter().map(|(_, name)| name).collect();
        self.let_go(txn, d.cascade, &gone, &uses, notices).await?;
        for (found, name) in &drop {
            let table = self.table(txn, found.table).await?;
            self.drop_of(txn, found, name, &table).await?;
            self.sweep_comments(txn, found.table).await?;
        }
        if !drop.is_empty() {
            self.bump(txn).await?;
        }
        Ok(())
    }

    /// Refuses to drop index `name` of `table` if a constraint is made of it.
    fn is_free(
        (found, name): &(Relation, &str),
        table: &Table,
        path: &[String],
    ) -> Result<(), Error> {
        let of_key = table.primary_key_id == Some(found.id);
        if of_key || table.unique_constraints.contains(*name) {
            let def = &table.def;
            let on = shown(path, &def.schema, &def.name);
            let on = format!("constraint {name} on table {on}");
            return Err(SqlError::new(
                SqlState::DEPENDENT_OBJECTS_STILL_EXIST,
                format!(
                    "cannot drop index {} because {on} requires it",
                    shown(path, &found.schema, name)
                ),
            )
            .with_hint(format!("You can drop {on} instead."))
            .into());
        }
        Ok(())
    }

    /// Drops index `name` of `table`.
    async fn drop_of(
        &self,
        txn: &Txn,
        found: &Relation,
        name: &str,
        table: &Table,
    ) -> Result<(), Error> {
        self.forget_parts(txn, found.table, found.id).await?;
        match table.searches.iter().any(|i| i.id == found.id) {
            true => {
                self.forget_search(txn, (found.table, &found.schema), (found.id, name))
                    .await?;
            }
            false => {
                self.forget_index(txn, table, (found.id, name)).await?;
            }
        }
        self.fence(txn, (found.table, found.group)).await
    }

    /// Drops a search index, given by its id and name, of a table, by its id and schema.
    pub(crate) async fn forget_search(
        &self,
        txn: &Txn,
        (table, schema): (u32, &str),
        (id, name): (u32, &str),
    ) -> Result<(), Error> {
        self.release(txn, schema, name).await?;
        let key = [id_datum(table), id_datum(id)];
        txn.write(&SEARCHES.key(self.id(), &key)?, None)?;
        self.forget_moved(txn, table, id).await?;
        self.mark(txn, id)
    }

    /// Drops an ordered index, given by its id and name, of a table that is locked against everybody. What SERIALIZABLE transactions read of it tells which writes they
    /// missed, and later writes of the table no longer meet it: it counts as read of the table's rows
    /// from now on, as `index_drop` has it.
    pub(crate) async fn forget_index(
        &self,
        txn: &Txn,
        table: &Table,
        (id, name): (u32, &str),
    ) -> Result<(), Error> {
        let of = table.def.id;
        self.unlink(txn, of, id).await?;
        self.release(txn, &table.def.schema, name).await?;
        let key = [id_datum(of), id_datum(id)];
        txn.write(&INDEXES.key(self.id(), &key)?, None)?;
        if table.unready.contains(&id) {
            txn.write(&UNREADY.key(self.id(), &key)?, None)?;
        }
        self.mark(txn, id)?;
        let entries = self.forget_moved(txn, of, id).await?;
        if table.is_divided() {
            return Ok(());
        }
        let heap = table.rows.stored_under()?;
        self.replace(txn, (of, table.group), (entries, heap)).await
    }

    /// Index `id` of a table, or its rows that were stored under that number, are over. What SERIALIZABLE
    /// transactions read of them counts from now on as read of the rows that are stored under `heap`. A
    /// spread database tests what was read at `COMMIT`: there the key that is written has been read by all
    /// who read of the index.
    pub(crate) async fn replace(
        &self,
        txn: &Txn,
        (table, group): (u32, u64),
        (id, heap): (u32, u32),
    ) -> Result<(), Error> {
        let of = (table, group);
        let count = self.count(txn, of, id).await;
        self.end(txn, of, [id], (count, false)).await?;
        if !self.is_spread() {
            let (mut index, mut rows) = (Vec::new(), Vec::new());
            key::begin(&mut index, self.id(), table, id);
            key::begin(&mut rows, self.id(), table, heap);
            txn.drop_index(&index, &rows)?;
        }
        Ok(())
    }

    /// About how many rows are stored under number `id` of a table in `group`; 0 if nobody can tell.
    async fn count(&self, txn: &Txn, (table, group): (u32, u64), id: u32) -> u32 {
        let mut prefix = Vec::with_capacity(key::PREFIX);
        key::begin(&mut prefix, self.id(), table, id);
        let (start, end) = key::all(&prefix);
        let (start, end) = (start.as_ref().map(|k| &**k), end.as_ref().map(|k| &**k));
        let weight = txn.weigh_at(group, start, end).await;
        weight.map_or(0, |w| u32::try_from(w.keys).unwrap_or(u32::MAX))
    }

    /// Marks what is stored under each of the numbers `ids` of a table in `group`, about `count` rows, as
    /// over (decision OQ-101): the files let go of it once no snapshot from before is open. No number is
    /// given twice, so nothing is written there any more. `gone` if the table goes with them.
    async fn end(
        &self,
        txn: &Txn,
        (table, group): (u32, u64),
        ids: impl IntoIterator<Item = u32>,
        (count, gone): (u32, bool),
    ) -> Result<(), Error> {
        let (mut ops, mark) = (RowOps::default(), over::value(count, gone));
        let mut prefix = Vec::with_capacity(key::PREFIX);
        for id in ids {
            prefix.clear();
            key::begin(&mut prefix, self.id(), table, id);
            ops.push(RowOp::Put(&prefix, &mark));
        }
        let groups = match self.is_spread() {
            true => self.groups_of(txn, table).await?,
            false => vec![group],
        };
        let at = txn.at_all(&groups, Vec::new).await?;
        // None has to be waited for.
        Ok(at.run_rows(txn.look().await?, &ops, 0).await.1?)
    }

    /// Marks an id as one that a dropped table or index had.
    pub(crate) fn mark(&self, txn: &Txn, id: u32) -> Result<(), Error> {
        let mut row = vec![Datum::Null; 8];
        (row[0], row[1]) = (id_datum(id), Datum::Bool(true));
        TABLES.put(txn, self.id(), &row)
    }

    pub(crate) async fn drop_one(&self, txn: &Txn, table: &Table) -> Result<(), Error> {
        let (db, id) = (self.id(), table.def.id);
        // An index has about as many entries as the table has rows.
        if !table.is_divided() {
            let (heap, of) = (table.rows.stored_under()?, (id, table.group));
            let count = self.count(txn, of, heap).await;
            self.take_away(txn, table)?;
            let ids = { table.indexes.iter() }.map(IndexDef::stored_under);
            let ids = ids.chain([heap]);
            self.end(txn, of, ids, (count, true)).await?;
        }
        self.note_uses(txn, &table.def, true)?;
        let schema = &table.def.schema;
        self.release(txn, schema, &table.def.name).await?;
        if let Some(n) = &table.primary_key_name {
            self.release(txn, schema, n).await?;
        }
        if let Some(key) = table.primary_key_id {
            self.mark(txn, key)?;
        }
        for i in &table.indexes {
            self.release(txn, schema, &i.name).await?;
            let key = [id_datum(id), id_datum(i.id)];
            txn.write(&INDEXES.key(db, &key)?, None)?;
            if table.unready.contains(&i.id) {
                txn.write(&UNREADY.key(db, &key)?, None)?;
            }
            self.forget_moved(txn, id, i.id).await?;
            self.mark(txn, i.id)?;
        }
        for i in &table.searches {
            self.release(txn, schema, &i.name).await?;
            txn.write(&SEARCHES.key(db, &[id_datum(id), id_datum(i.id)])?, None)?;
            self.forget_moved(txn, id, i.id).await?;
            self.mark(txn, i.id)?;
        }
        if let Some(m) = &table.def.made {
            self.forget_query(txn, &m.view).await?;
            txn.write(&MATVIEWS.key(db, &[id_datum(id)])?, None)?;
        }
        for k in &table.foreign {
            self.forget_foreign(txn, k)?;
        }
        for c in &table.def.checks {
            txn.write(&CHECKS.key(db, &[id_datum(id), id_datum(c.id)])?, None)?;
        }
        if table.group != self.home() || !table.copies.is_empty() {
            txn.write(&PLACES.key(db, &[id_datum(id)])?, None)?;
            self.fence(txn, (id, table.group)).await?;
        }
        self.forget_division(txn, table)?;
        self.forget_comments(txn, id).await?;
        self.forget_added_before(txn, id, usize::MAX).await?;
        if table.def.heap != 0 && !table.is_divided() {
            txn.write(&HEAPS.key(db, &[id_datum(id)])?, None)?;
            self.mark(txn, table.def.heap)?;
        }
        for n in (0..).take(table.def.columns.len()) {
            txn.write(&COLUMNS.key(db, &[id_datum(id), Datum::Int4(n)])?, None)?;
        }
        self.mark(txn, id)
    }
}
