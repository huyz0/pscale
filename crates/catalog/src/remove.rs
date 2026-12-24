//! `DROP TABLE` and `DROP INDEX`.

use std::collections::BTreeSet;

use pscale_exec::func::quote_ident;
use pscale_exec::types::Datum;
use pscale_sql::utility::{Drop, TableName};
use pscale_sql::{SqlError, SqlState};
use pscale_store::Txn;
use pscale_txn::LockMode;

use crate::define::{Notice, Relation, error, schema_known, undefined};
use crate::snapshot::Table;
use crate::stored::{COLUMNS, Cursor, INDEXES, PLACES, SEARCHES, TABLES, corrupt, id_datum};
use crate::{Database, Error};

/// What is said of a table or an index `name` that is not there: a notice or an error.
fn missing(kind: &str, name: &TableName, if_exists: bool) -> Result<Notice, Error> {
    let schema = name.schema.as_ref().filter(|s| !schema_known(s));
    if if_exists {
        return Ok(Notice {
            code: "00000",
            message: match schema {
                Some(s) => format!("schema \"{s}\" does not exist, skipping"),
                None => format!("{kind} \"{}\" does not exist, skipping", name.name),
            },
        });
    }
    Err(match (schema, kind) {
        (None, "index") => {
            let e = format!("index \"{}\" does not exist", name.name);
            error(SqlState::UNDEFINED_OBJECT, e)
        }
        // The message has the name alone, unless its schema is what is missing.
        _ => {
            let schema = schema.cloned();
            undefined(
                kind,
                &TableName {
                    schema,
                    ..name.clone()
                },
            )
        }
    })
}

impl Database {
    /// `DROP TABLE`: the names go and the ids stay marked. The rows are reclaimed by the storage
    /// below; until then nothing reads them. `notices` are the client's even when it fails.
    pub async fn drop_table(
        &self,
        txn: &Txn,
        d: &Drop,
        path: &[String],
        notices: &mut Vec<Notice>,
    ) -> Result<(), Error> {
        // Every name is looked up before anything is dropped, as RemoveRelations does.
        let mut drop = BTreeSet::new();
        for t in &d.names {
            let found = self.find_and_lock(txn, t, path, LockMode::Update).await?;
            match found {
                Some(r) if r.is_table() => {
                    drop.insert(r.id);
                }
                Some(_) => {
                    return Err(SqlError::new(
                        SqlState::WRONG_OBJECT_TYPE,
                        format!("\"{}\" is not a table", t.name),
                    )
                    .with_hint("Use DROP INDEX to remove an index.")
                    .into());
                }
                None => notices.push(missing("table", t, d.if_exists)?),
            }
        }
        for id in &drop {
            self.drop_one(txn, *id).await?;
        }
        if !drop.is_empty() {
            self.bump(txn)?;
        }
        Ok(())
    }

    /// `DROP INDEX`, of search indexes only so far: the name and the definition go. A search index's files follow once the bucket
    /// is told of the new catalog.
    pub async fn drop_index(
        &self,
        txn: &Txn,
        d: &Drop,
        path: &[String],
        notices: &mut Vec<Notice>,
    ) -> Result<(), Error> {
        let mut drop: Vec<(Relation, &str)> = Vec::new();
        for t in &d.names {
            match self.find_index_and_lock(txn, t, path).await? {
                Some(r) if !r.is_table() => {
                    if drop.iter().all(|(d, _)| d.id != r.id) {
                        drop.push((r, &t.name));
                    }
                }
                Some(_) => {
                    return Err(SqlError::new(
                        SqlState::WRONG_OBJECT_TYPE,
                        format!("\"{}\" is not an index", t.name),
                    )
                    .with_hint("Use DROP TABLE to remove a table.")
                    .into());
                }
                None => notices.push(missing("index", t, d.if_exists)?),
            }
        }
        for (found, name) in &drop {
            let table = self.table(txn, found.table).await?;
            self.drop_of(txn, found, name, &table, path).await?;
        }
        if !drop.is_empty() {
            self.bump(txn)?;
        }
        Ok(())
    }

    /// Drops index `name` of `table`, unless a constraint needs it.
    async fn drop_of(
        &self,
        txn: &Txn,
        found: &Relation,
        name: &str,
        table: &Table,
        path: &[String],
    ) -> Result<(), Error> {
        let key = [id_datum(found.table), id_datum(found.id)];
        let search = table.searches.iter().any(|i| i.id == found.id);
        let constraint = if table.primary_key_id == Some(found.id) {
            true
        } else if search {
            false
        } else {
            let row = INDEXES.latest(txn, self.id(), &key).await?;
            let mut c = Cursor::new(row.ok_or_else(corrupt)?);
            for _ in 0..2 {
                c.id()?;
            }
            c.text()?;
            c.flag()?;
            c.flag()?
        };
        if constraint {
            let def = &table.def;
            let seen = |schema: &String, name| match path.contains(schema) {
                true => quote_ident(name),
                false => format!("{}.{}", quote_ident(schema), quote_ident(name)),
            };
            let on = seen(&def.schema, &def.name);
            let on = format!("constraint {name} on table {on}");
            return Err(SqlError::new(
                SqlState::DEPENDENT_OBJECTS_STILL_EXIST,
                format!(
                    "cannot drop index {} because {on} requires it",
                    seen(&found.schema, name)
                ),
            )
            .with_hint(format!("You can drop {on} instead."))
            .into());
        }
        if !search {
            // What serializable transactions read of it says which writes they missed, and later
            // writers would no longer meet it: `index_drop` moves it to the table first.
            return Err(SqlError::unsupported("DROP INDEX of an index that keeps an order").into());
        }
        self.release(txn, &found.schema, name).await?;
        txn.write(&SEARCHES.key(self.id(), &key)?, None)?;
        self.mark(txn, found.id)?;
        self.fence(txn, (found.table, found.group)).await
    }

    /// Marks an id as one that a dropped table or index had.
    fn mark(&self, txn: &Txn, id: u32) -> Result<(), Error> {
        let mut row = vec![Datum::Null; 8];
        (row[0], row[1]) = (id_datum(id), Datum::Bool(true));
        TABLES.put(txn, self.id(), &row)
    }

    async fn drop_one(&self, txn: &Txn, id: u32) -> Result<(), Error> {
        let db = self.id();
        let table = self.table(txn, id).await?;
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
            txn.write(&INDEXES.key(db, &[id_datum(id), id_datum(i.id)])?, None)?;
            self.mark(txn, i.id)?;
        }
        for i in &table.searches {
            self.release(txn, schema, &i.name).await?;
            txn.write(&SEARCHES.key(db, &[id_datum(id), id_datum(i.id)])?, None)?;
            self.mark(txn, i.id)?;
        }
        if table.group != self.home() {
            txn.write(&PLACES.key(db, &[id_datum(id)])?, None)?;
            self.fence(txn, (id, table.group)).await?;
        }
        for n in (0..).take(table.def.columns.len()) {
            txn.write(&COLUMNS.key(db, &[id_datum(id), Datum::Int4(n)])?, None)?;
        }
        self.mark(txn, id)
    }
}
