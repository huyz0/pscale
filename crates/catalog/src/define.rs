//! The definitions: `CREATE TABLE`, and what `CREATE INDEX` and the drops share with it.
//!
//! A definition is a transaction's ordinary writes: the relation's name is a unique row, so a
//! second creator waits for the first; the table's row is its lock; and the version row's commit
//! makes the new catalog version.

use std::sync::Arc;

use pscale_exec::plan::TableRef;
use pscale_exec::scalar::Style;
use pscale_exec::scalar::ops::output;
use pscale_exec::types::{Datum, TypeKind};
use pscale_sql::types::{INT8, SqlType};
use pscale_sql::utility::{CreateTable, KeyDef, NewCheck, TableName, key_type};
use pscale_sql::{CheckDef, ColumnDef, IndexDef, SqlError, SqlState};
use pscale_store::Txn;
use pscale_txn::{Insert, LockMode};

use crate::names::candidate;
use crate::snapshot::{Snapshot, Table};
use crate::stored::{
    At, CHECKS, COLUMNS, Cursor, INDEXES, PLACES, RELATIONS, TABLES, corrupt, id_datum, number,
    ordinals, text,
};
use crate::{Database, Error};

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
    /// Its table, which is itself if it is one.
    pub table: u32,
    /// The group that the table is in.
    pub group: u64,
}

impl Relation {
    /// Whether it is a table, not an index.
    pub fn is_table(&self) -> bool {
        self.id == self.table
    }
}

pub(crate) fn error(code: SqlState, message: String) -> Error {
    SqlError::new(code, message).into()
}

pub(crate) fn exists(name: &str) -> Error {
    error(
        SqlState::DUPLICATE_TABLE,
        format!("relation \"{name}\" already exists"),
    )
}

pub(crate) fn skipped_existing(name: &str) -> Notice {
    Notice {
        code: "42P07",
        message: format!("relation \"{name}\" already exists, skipping"),
    }
}

/// Whether a name may stand in `schema`, though nothing is made in the system's.
pub fn schema_known(schema: &str) -> bool {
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
            // As the type whose order it has is written: a `regclass` as its number.
            Datum::Word(kind, v) if kind.is_reg() => out.push_str(&v.to_string()),
            Datum::Packed(TypeKind::Int2Vector, b) => {
                output(&Datum::Array(b.clone()), style, &mut out);
            }
            d => output(d, style, &mut out),
        }
    }
    out.push(')');
    out
}

impl Database {
    /// Takes `name` for relation `id` of table `table`; false if another relation has it.
    /// Waits for a transaction that may be taking it, or giving it up.
    pub(crate) async fn claim(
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
    pub(crate) async fn find(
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
                let table = c.id()?;
                return Ok(Some(Relation {
                    schema: schema.clone(),
                    id,
                    table,
                    group: self.group_of(txn, table).await?,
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
            if !found.is_table() {
                return Ok(Some(found));
            }
            if self.still(txn, name, path, &found, mode).await? {
                return Ok(Some(found));
            }
        }
    }

    /// The same for an index and the lock of its table.
    pub(crate) async fn find_index_and_lock(
        &self,
        txn: &Txn,
        name: &TableName,
        path: &[String],
    ) -> Result<Option<Relation>, Error> {
        loop {
            let Some(found) = self.find(txn, name, path).await? else {
                return Ok(None);
            };
            if found.is_table()
                || self
                    .still(txn, name, path, &found, LockMode::Update)
                    .await?
            {
                return Ok(Some(found));
            }
        }
    }

    /// Locks the table of `found`: whether `name` still means the same once that is done.
    async fn still(
        &self,
        txn: &Txn,
        name: &TableName,
        path: &[String],
        found: &Relation,
        mode: LockMode,
    ) -> Result<bool, Error> {
        self.lock_table(txn, (found.table, found.group), mode)
            .await?;
        let now = self.find(txn, name, path).await?;
        Ok(now.is_some_and(|r| r.id == found.id))
    }

    /// Takes the name given, or the first free one Postgres would make up, unlike those of the
    /// constraints `others`.
    pub(crate) async fn claim_index(
        &self,
        txn: &Txn,
        schema: &str,
        given: Option<&str>,
        made_up: (&str, &[&str], &str),
        ids: (u32, u32),
        others: &[NewCheck],
    ) -> Result<Option<String>, Error> {
        if let Some(name) = given {
            let ours = self.claim(txn, schema, name, ids.0, ids.1).await?;
            if ours && others.iter().any(|c| c.name == name) {
                let table = made_up.0;
                return Err(error(
                    SqlState::DUPLICATE_OBJECT,
                    format!("constraint \"{name}\" for relation \"{table}\" already exists"),
                ));
            }
            return Ok(ours.then(|| name.to_string()));
        }
        let (table, columns, label) = made_up;
        for pass in 0.. {
            let name = candidate(table, columns, label, pass);
            let clash = others.iter().any(|c| c.name == name);
            if !clash && self.claim(txn, schema, &name, ids.0, ids.1).await? {
                return Ok(Some(name));
            }
        }
        unreachable!("a table has fewer indexes than there are numbers")
    }

    pub(crate) fn put_index(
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

    pub(crate) fn put_check(&self, txn: &Txn, table: u32, c: &CheckDef) -> Result<(), Error> {
        let row = [
            id_datum(table),
            id_datum(c.id),
            text(&c.name),
            text(&c.expr),
            Datum::Bool(c.valid),
            Datum::Bool(c.no_inherit),
        ];
        CHECKS.put(txn, self.id(), &row)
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
        // Names of constraints are looked up only to make one up.
        let made_up = new.names_checks();
        let known = match made_up {
            true => Box::pin(Snapshot::load(txn, self, At::Latest, None, 0)).await?,
            false => Snapshot::default(),
        };
        new.settle(schema, style, now, &mut |column, before| {
            let column = column.as_slice();
            let free = |n: &String| {
                !known.has_constraint(schema, n) && before.iter().all(|c| c.name != *n)
            };
            let mut names = (0..).map(|pass| candidate(name, column, "check", pass));
            names.find(free).unwrap_or_default()
        })?;
        let group = self.place(id, new.group)?;
        if group != self.home() {
            PLACES.put(txn, db, &[id_datum(id), number(group)?])?;
        }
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
                    .claim_index(txn, schema, given, made_up, (key, id), &new.checks)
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
                .claim_index(txn, schema, given, made_up, (index, id), &new.checks)
                .await?;
            let def = IndexDef {
                id: index,
                name: n.ok_or_else(|| taken(k))?,
                columns: k.columns.clone(),
                unique: true,
            };
            self.put_index(txn, id, &def, true)?;
        }
        for c in &new.checks {
            let check = CheckDef {
                id: self.take_id()?,
                name: c.name.clone(),
                expr: c.expr.clone(),
                valid: true,
                no_inherit: c.no_inherit,
            };
            self.put_check(txn, id, &check)?;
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
        let one = Snapshot::load(txn, self, At::Latest, Some(id), 0).await?;
        one.into_table(id).ok_or_else(corrupt)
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
