//! The definitions: `CREATE TABLE`, `CREATE INDEX`, and what `DROP TABLE` shares with them.
//!
//! A definition is a transaction's ordinary writes: the relation's name is a unique row, so a
//! second creator waits for the first; the table's row is its lock; and the version row's commit
//! makes the new catalog version.

use std::ops::ControlFlow;
use std::sync::Arc;

use pscale_exec::batch::Column;
use pscale_exec::plan::TableRef;
use pscale_exec::row::Decoder;
use pscale_exec::scalar::Style;
use pscale_exec::scalar::ops::output;
use pscale_exec::types::Datum;
use pscale_sql::types::{INT8, SqlType};
use pscale_sql::utility::{
    CreateIndex, CreateTable, KeyDef, TableName, is_system_column, key_type, on_system_column,
};
use pscale_sql::{ColumnDef, IndexDef, SqlError, SqlState};
use pscale_store::Txn;
use pscale_txn::{Insert, LockMode};

use crate::entry::{index_entry, row_key};
use crate::names::candidate;
use crate::snapshot::{Snapshot, Table};
use crate::stored::{
    At, COLUMNS, Cursor, INDEXES, RELATIONS, TABLES, corrupt, each_latest, id_datum, ordinals, text,
};
use crate::{Database, Error, Violation};

/// What a definition tells the client besides its success.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    /// Its SQLSTATE.
    pub code: &'static str,
    /// Its message, at level `NOTICE`.
    pub message: String,
}

/// A relation found by its name.
pub(crate) struct Relation {
    pub schema: String,
    pub id: u32,
    /// Whether it is a table, not an index.
    pub is_table: bool,
}

pub(crate) fn error(code: SqlState, message: String) -> Error {
    SqlError::new(code, message).into()
}

fn exists(name: &str) -> Error {
    error(
        SqlState::DUPLICATE_TABLE,
        format!("relation \"{name}\" already exists"),
    )
}

fn skipped_existing(name: &str) -> Notice {
    Notice {
        code: "42P07",
        message: format!("relation \"{name}\" already exists, skipping"),
    }
}

/// Whether a name may stand in `schema`, though nothing is made in the system's.
pub(crate) fn schema_known(schema: &str) -> bool {
    schema_exists(schema) || matches!(schema, "pg_catalog" | "information_schema")
}

fn schema_exists(schema: &str) -> bool {
    schema == "public"
}

/// `RangeVarGetCreationNamespace`: where a new relation goes.
fn creation_schema(table: &TableName, path: &[String]) -> Result<String, Error> {
    let missing = |message| {
        let mut e = SqlError::new(SqlState::INVALID_SCHEMA_NAME, message);
        e.position = table.position;
        Error::from(e)
    };
    match &table.schema {
        Some(s) if schema_exists(s) => Ok(s.clone()),
        Some(s) if matches!(&**s, "pg_catalog" | "information_schema") => {
            Err(SqlError::unsupported("a table in a system schema").into())
        }
        Some(s) => Err(missing(format!("schema \"{s}\" does not exist"))),
        None => path
            .iter()
            .find(|s| schema_exists(s))
            .cloned()
            .ok_or_else(|| missing("no schema has been selected to create in".into())),
    }
}

/// `Key (a, b)=(1, x)`: `BuildIndexValueDescription`, as a unique violation's detail begins.
pub fn key_text(table: &TableRef, columns: &[usize], row: &[Datum], style: &Style) -> String {
    let mut out = String::from("Key (");
    for (i, c) in columns.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(&table.columns[*c].name);
    }
    out.push_str(")=(");
    for (i, c) in columns.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        match &row[*c] {
            Datum::Null => out.push_str("null"),
            d => output(d, style, &mut out),
        }
    }
    out.push(')');
    out
}

impl Database {
    /// Takes `name` for relation `id` of table `table`; false if another relation has it.
    /// Waits for a transaction that may be taking it, or giving it up.
    async fn claim(
        &self,
        txn: &Txn,
        schema: &str,
        name: &str,
        id: u32,
        table: u32,
    ) -> Result<bool, Error> {
        let row = [text(schema), text(name), id_datum(id), id_datum(table)];
        let (key, value) = (RELATIONS.key(self.id(), &row)?, RELATIONS.value(&row)?);
        Ok(txn.insert_unique(&key, &value).await? == Insert::Inserted)
    }

    /// Gives a name back. The lock makes who wants it wait for this transaction.
    pub(crate) async fn release(&self, txn: &Txn, schema: &str, name: &str) -> Result<(), Error> {
        let key = RELATIONS.key(self.id(), &[text(schema), text(name)])?;
        txn.lock_object(&key, LockMode::Update).await?;
        Ok(txn.write(&key, None)?)
    }

    /// Finds a relation by name in the newest catalog and this transaction's own changes.
    async fn find(
        &self,
        txn: &Txn,
        name: &TableName,
        path: &[String],
    ) -> Result<Option<Relation>, Error> {
        let given = name.schema.as_ref().map(std::slice::from_ref);
        for schema in given.unwrap_or(path) {
            let key = [text(schema), text(&name.name)];
            if let Some(row) = RELATIONS.latest(txn, self.id(), &key).await? {
                let mut c = Cursor::new(row);
                for _ in 0..2 {
                    c.text()?;
                }
                let id = c.id()?;
                return Ok(Some(Relation {
                    schema: schema.clone(),
                    id,
                    is_table: c.id()? == id,
                }));
            }
        }
        Ok(None)
    }

    /// `RangeVarGetRelidExtended`: finds a relation and locks it if it is a table, looking
    /// again after a wait, as the name may have come to mean another.
    pub(crate) async fn find_and_lock(
        &self,
        txn: &Txn,
        name: &TableName,
        path: &[String],
        mode: LockMode,
    ) -> Result<Option<Relation>, Error> {
        loop {
            let Some(found) = self.find(txn, name, path).await? else {
                return Ok(None);
            };
            if !found.is_table {
                return Ok(Some(found));
            }
            self.lock_table(txn, found.id, mode).await?;
            if self
                .find(txn, name, path)
                .await?
                .is_some_and(|r| r.id == found.id)
            {
                return Ok(Some(found));
            }
        }
    }

    /// Takes the name given, or the first free one Postgres would make up.
    async fn claim_index(
        &self,
        txn: &Txn,
        schema: &str,
        given: Option<&str>,
        made_up: (&str, &[&str], &str),
        ids: (u32, u32),
    ) -> Result<Option<String>, Error> {
        if let Some(name) = given {
            let ours = self.claim(txn, schema, name, ids.0, ids.1).await?;
            return Ok(ours.then(|| name.to_string()));
        }
        let (table, columns, label) = made_up;
        for pass in 0.. {
            let name = candidate(table, columns, label, pass);
            if self.claim(txn, schema, &name, ids.0, ids.1).await? {
                return Ok(Some(name));
            }
        }
        unreachable!("a table has fewer indexes than there are numbers")
    }

    fn put_index(
        &self,
        txn: &Txn,
        table: u32,
        index: &IndexDef,
        constraint: bool,
    ) -> Result<(), Error> {
        INDEXES.put(
            txn,
            self.id(),
            &[
                id_datum(table),
                id_datum(index.id),
                text(&index.name),
                Datum::Bool(index.unique),
                Datum::Bool(constraint),
                ordinals(&index.columns),
            ],
        )
    }

    /// `CREATE TABLE`. `path` is the search path; `style` and `now`, the transaction's start, are
    /// what defaults are read under. The checks come in Postgres's order.
    pub async fn create_table(
        &self,
        txn: &Txn,
        t: &CreateTable,
        path: &[String],
        (style, now): (&Style, Option<i64>),
    ) -> Result<Option<Notice>, Error> {
        let (db, schema) = (self.id(), creation_schema(&t.table, path)?);
        let (schema, name) = (&*schema, &*t.table.name);
        let id = self.take_id()?;
        let free = self.claim(txn, schema, name, id, id).await?;
        if !free && t.if_not_exists {
            return Ok(Some(skipped_existing(name)));
        }
        let mut new = t.read()?;
        if !free {
            return Err(exists(name));
        }
        new.settle(style, now)?;
        let given: Vec<Arc<str>> = new.columns.iter().map(|c| Arc::clone(&c.name)).collect();
        let named = |k: &KeyDef| -> Vec<&str> { k.columns.iter().map(|c| &*given[*c]).collect() };
        let mut columns = new.columns;
        for c in new
            .primary_key
            .iter()
            .chain(&new.uniques)
            .flat_map(|k| &k.columns)
        {
            key_type(columns[*c].ty.oid)?;
        }
        let taken = |k: &KeyDef| exists(k.name.as_deref().unwrap_or_default());
        let (key_id, key_name, key) = match &new.primary_key {
            Some(k) => {
                let made_up = (name, &[][..], "pkey");
                let key = self.take_id()?;
                let given = k.name.as_deref();
                let n = self
                    .claim_index(txn, schema, given, made_up, (key, id))
                    .await?;
                let n = text(&n.ok_or_else(|| taken(k))?);
                (id_datum(key), n, k.columns.clone())
            }
            None => {
                columns.push(ColumnDef {
                    name: "".into(),
                    ty: SqlType::new(INT8),
                    not_null: true,
                    default: None,
                    stats: None,
                });
                (Datum::Null, Datum::Null, vec![columns.len() - 1])
            }
        };
        for k in &new.uniques {
            let index = self.take_id()?;
            let names = named(k);
            let made_up = (name, &names[..], "key");
            let given = k.name.as_deref();
            let n = self
                .claim_index(txn, schema, given, made_up, (index, id))
                .await?;
            let def = IndexDef {
                id: index,
                name: n.ok_or_else(|| taken(k))?,
                columns: k.columns.clone(),
                unique: true,
            };
            self.put_index(txn, id, &def, true)?;
        }
        for (i, c) in (0..).zip(&columns) {
            COLUMNS.put(
                txn,
                db,
                &[
                    id_datum(id),
                    Datum::Int4(i),
                    text(&c.name),
                    id_datum(c.ty.oid),
                    Datum::Int4(c.ty.typmod),
                    Datum::Bool(c.not_null),
                    c.default.as_deref().map_or(Datum::Null, text),
                ],
            )?;
        }
        let row = [
            id_datum(id),
            Datum::Bool(false),
            text(schema),
            text(name),
            Datum::Int4(i32::try_from(columns.len()).unwrap_or(-1)),
            key_id,
            key_name,
            ordinals(&key),
        ];
        TABLES.put(txn, db, &row)?;
        self.bump(txn)?;
        Ok(None)
    }

    /// Table `id` as the newest catalog and this transaction have it.
    pub(crate) async fn table(&self, txn: &Txn, id: u32) -> Result<Table, Error> {
        let one = Snapshot::load(txn, self.id(), At::Latest, Some(id), 0).await?;
        one.into_table(id).ok_or_else(corrupt)
    }

    /// `CREATE INDEX`: once no transaction that wrote the table is open, gives every newest row
    /// an entry. `style` prints a date in an error.
    pub async fn create_index(
        &self,
        txn: &Txn,
        c: &CreateIndex,
        path: &[String],
        style: &Style,
    ) -> Result<Option<Notice>, Error> {
        let found = self
            .find_and_lock(txn, &c.table, path, LockMode::NoKeyUpdate)
            .await?;
        let Some(found) = found else {
            return Err(undefined("relation", &c.table));
        };
        if !found.is_table {
            return Err(SqlError::new(
                SqlState::WRONG_OBJECT_TYPE,
                format!("cannot open relation \"{}\"", c.table.name),
            )
            .with_detail("This operation is not supported for indexes.")
            .into());
        }
        let table = self.table(txn, found.id).await?;
        let names: Vec<&str> = c.columns.iter().map(|n| &**n).collect();
        let columns: Vec<Option<usize>> = names
            .iter()
            .map(|n| {
                let visible = |d: &ColumnDef| !d.is_hidden() && *d.name == **n;
                let at = table.def.columns.iter().position(visible);
                if at.is_none() && !is_system_column(n) {
                    return Err(error(
                        SqlState::UNDEFINED_COLUMN,
                        format!("column \"{n}\" does not exist"),
                    ));
                }
                Ok(at)
            })
            .collect::<Result<_, _>>()?;
        let columns: Option<Vec<usize>> = columns.into_iter().collect();
        let columns = columns.ok_or_else(on_system_column)?;
        for c in &columns {
            key_type(table.def.columns[*c].ty.oid)?;
        }
        let id = self.take_id()?;
        let given = c.name.as_deref();
        if let Some(n) = given
            && !self.claim(txn, &found.schema, n, id, found.id).await?
        {
            if c.if_not_exists {
                return Ok(Some(skipped_existing(n)));
            }
            return Err(exists(n));
        }
        let name = match given {
            Some(n) => n.to_string(),
            None => {
                let made_up = (&*table.def.name, &names[..], "idx");
                let n = self
                    .claim_index(txn, &found.schema, None, made_up, (id, found.id))
                    .await?;
                n.ok_or_else(corrupt)?
            }
        };
        let index = IndexDef {
            id,
            name,
            columns,
            unique: c.unique,
        };
        self.build(txn, &table, &index, style).await?;
        self.put_index(txn, found.id, &index, false)?;
        self.bump(txn)?;
        Ok(None)
    }

    /// Writes an entry for every row of `table`, whose lock keeps writers out.
    async fn build(
        &self,
        txn: &Txn,
        table: &Table,
        index: &IndexDef,
        style: &Style,
    ) -> Result<(), Error> {
        let rows = &table.rows;
        let mut wanted = vec![false; rows.columns.len()];
        for c in index.columns.iter().chain(&rows.primary_key) {
            wanted[*c] = true;
        }
        let mut decoder = Decoder::new(&rows.columns, &wanted)?;
        let mut columns: Vec<Column> = rows
            .columns
            .iter()
            .map(|f| Column::with_capacity(f.ty, 1))
            .collect::<Result<_, _>>()?;
        let mut row = vec![Datum::Null; rows.columns.len()];
        let (mut own, mut key, mut value) = (Vec::new(), Vec::new(), Vec::new());
        each_latest(txn, self.id(), table.def.id, |_, v| {
            for c in &mut columns {
                c.values.clear();
                c.validity = None;
            }
            decoder.row(v, &mut columns)?;
            decoder.finish(&mut columns);
            for (i, _) in wanted.iter().enumerate().filter(|(_, w)| **w) {
                row[i] = columns[i].datum(0);
            }
            row_key(&mut own, self.id(), rows, &row)?;
            let alone = index_entry(&mut key, &mut value, self.id(), rows, index, &row, &own)?;
            // Nobody else writes under a new index's id.
            if alone && txn.wrote(&key)? {
                return Err(Error::Violation(Box::new(Violation {
                    error: SqlError::new(
                        SqlState::UNIQUE_VIOLATION,
                        format!("could not create unique index \"{}\"", index.name),
                    )
                    .with_detail(format!(
                        "{} is duplicated.",
                        key_text(rows, &index.columns, &row, style)
                    )),
                    schema: table.def.schema.clone(),
                    table: table.def.name.clone(),
                    column: None,
                    constraint: Some(index.name.clone()),
                })));
            }
            txn.write(&key, Some(&value))?;
            Ok(ControlFlow::Continue(()))
        })
        .await
    }
}

/// The error for `name` that no relation has: of its schema, if that is what is missing.
pub(crate) fn undefined(kind: &str, name: &TableName) -> Error {
    match &name.schema {
        Some(s) if !schema_known(s) => error(
            SqlState::INVALID_SCHEMA_NAME,
            format!("schema \"{s}\" does not exist"),
        ),
        _ => error(
            SqlState::UNDEFINED_TABLE,
            format!("{kind} \"{name}\" does not exist"),
        ),
    }
}
