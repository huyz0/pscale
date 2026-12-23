//! `DROP TABLE`.

use std::collections::BTreeSet;

use pscale_exec::types::Datum;
use pscale_sql::utility::{DropTable, TableName};
use pscale_sql::{SqlError, SqlState};
use pscale_store::Txn;
use pscale_txn::LockMode;

use crate::define::{Notice, schema_known, undefined};
use crate::stored::{COLUMNS, INDEXES, PLACES, TABLES, id_datum};
use crate::{Database, Error};

impl Database {
    /// `DROP TABLE`: the names go and the ids stay marked. The rows are reclaimed by the storage
    /// below; until then nothing reads them. `notices` are the client's even when it fails.
    pub async fn drop_table(
        &self,
        txn: &Txn,
        d: &DropTable,
        path: &[String],
        notices: &mut Vec<Notice>,
    ) -> Result<(), Error> {
        // Every name is looked up before anything is dropped, as RemoveRelations does.
        let mut drop = BTreeSet::new();
        for t in &d.tables {
            let missing_schema = t.schema.as_ref().filter(|s| !schema_known(s));
            let found = self.find_and_lock(txn, t, path, LockMode::Update).await?;
            match found {
                Some(r) if r.is_table => {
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
                None if d.if_exists => notices.push(Notice {
                    code: "00000",
                    message: match missing_schema {
                        Some(s) => format!("schema \"{s}\" does not exist, skipping"),
                        None => format!("table \"{}\" does not exist, skipping", t.name),
                    },
                }),
                None => {
                    // The message has the name alone, unless its schema is what is missing.
                    let schema = t.schema.clone().filter(|_| missing_schema.is_some());
                    let name = TableName {
                        schema,
                        ..t.clone()
                    };
                    return Err(undefined("table", &name));
                }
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

    async fn drop_one(&self, txn: &Txn, id: u32) -> Result<(), Error> {
        let db = self.id();
        let table = self.table(txn, id).await?;
        let schema = &table.def.schema;
        self.release(txn, schema, &table.def.name).await?;
        if let Some(n) = &table.primary_key_name {
            self.release(txn, schema, n).await?;
        }
        let mark = |id| {
            let mut row = vec![Datum::Null; 8];
            (row[0], row[1]) = (id_datum(id), Datum::Bool(true));
            TABLES.put(txn, db, &row)
        };
        if let Some(key) = table.primary_key_id {
            mark(key)?;
        }
        for i in &table.indexes {
            self.release(txn, schema, &i.name).await?;
            txn.write(&INDEXES.key(db, &[id_datum(id), id_datum(i.id)])?, None)?;
            mark(i.id)?;
        }
        if table.group != self.home() {
            txn.write(&PLACES.key(db, &[id_datum(id)])?, None)?;
            self.fence(txn, (id, table.group)).await?;
        }
        for n in (0..).take(table.def.columns.len()) {
            txn.write(&COLUMNS.key(db, &[id_datum(id), Datum::Int4(n)])?, None)?;
        }
        mark(id)
    }
}
