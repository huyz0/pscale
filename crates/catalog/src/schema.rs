//! Schemas: which there are, and `CREATE` and `ALTER SCHEMA` (`schemacmds.c`).

mod drop;
mod moved;

use std::collections::{BTreeMap, BTreeSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use pscale_exec::types::Datum;
use pscale_sql::utility::TableName;
use pscale_sql::{SequenceDef, SqlError, SqlState};
use pscale_store::Txn;
use pscale_txn::LockMode;

use crate::define::{Notice, error};
use crate::snapshot::Snapshot;
use crate::stored::{At, Cursor, SCHEMAS, id_datum, text};
use crate::{Database, Error};

/// The one that every database begins with, and whose it is then.
const PUBLIC: &str = "public";
const PUBLIC_ID: u32 = 2200;
/// The system table that schemas are in.
pub(crate) const NAMESPACE: u32 = 2615;
/// `pg_database_owner`.
const OWNER: u32 = 6171;

/// A schema of the database's own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Schema {
    /// Its number (`pg_namespace.oid`).
    pub id: u32,
    /// The number of the role whose it is.
    pub owner: u32,
    /// Whether everybody may use it, as the first one of a database.
    pub open: bool,
}

/// The schemas of a database but for the system's.
#[derive(Debug, PartialEq)]
pub struct Schemas {
    all: BTreeMap<String, Schema>,
    number: u64,
}

const FIRST: Schema = Schema {
    id: PUBLIC_ID,
    owner: OWNER,
    open: true,
};

impl Default for Schemas {
    /// Those of a new database.
    fn default() -> Self {
        Schemas::of([(PUBLIC.to_string(), FIRST)].into())
    }
}

/// Whether `name` is one of the schemas that every database has and keeps.
pub fn is_system(name: &str) -> bool {
    matches!(name, "pg_catalog" | "information_schema" | "pg_toast")
}

fn read(row: Vec<Datum>) -> Result<(String, Option<Schema>), Error> {
    let mut c = Cursor::new(row);
    let (name, id, owner, open) = (c.text()?, c.id()?, c.id()?, c.flag()?);
    let schema = Schema { id, owner, open };
    Ok((name, (id != 0).then_some(schema)))
}

fn no_schema(name: &str) -> Error {
    let e = format!("schema \"{name}\" does not exist");
    error(SqlState::INVALID_SCHEMA_NAME, e)
}

/// That there is no relation `name`: or its schema, if that is not `known` and is what is missing.
pub(crate) fn undefined_in(kind: &str, name: &TableName, known: bool) -> Error {
    match &name.schema {
        Some(s) if !known => no_schema(s),
        _ => error(
            SqlState::UNDEFINED_TABLE,
            format!("{kind} \"{name}\" does not exist"),
        ),
    }
}

impl Schemas {
    pub(crate) async fn load(txn: &Txn, db: u64, at: At) -> Result<Schemas, Error> {
        let mut all = Schemas::default().all;
        for row in SCHEMAS.all(txn, db, at, None).await?.iter() {
            let (name, schema) = read(row)?;
            match schema {
                Some(s) => all.insert(name, s),
                None => all.remove(&name),
            };
        }
        Ok(Schemas::of(all))
    }

    fn of(all: BTreeMap<String, Schema>) -> Schemas {
        let mut number = DefaultHasher::new();
        for (name, s) in &all {
            (name, s.id).hash(&mut number);
        }
        Schemas {
            number: number.finish(),
            all,
        }
    }

    /// One that is another for other schemas.
    pub(crate) fn number(&self) -> u64 {
        self.number
    }
}

impl Snapshot {
    /// All of [`Self::schemas`]: the same allocation in one catalog.
    pub fn schema_set(&self) -> &Arc<Schemas> {
        &self.defined.schemas
    }

    /// The schemas by name, but for the system's.
    pub fn schemas(&self) -> impl Iterator<Item = (&str, Schema)> {
        self.defined
            .schemas
            .all
            .iter()
            .map(|(name, s)| (&**name, *s))
    }

    /// The schema `name`, if it is not one of the system's.
    pub fn schema(&self, name: &str) -> Option<Schema> {
        self.defined.schemas.all.get(name).copied()
    }

    /// The name of schema `id`, likewise.
    pub fn schema_name(&self, id: u32) -> Option<&str> {
        self.schemas()
            .find(|(_, s)| s.id == id)
            .map(|(name, _)| name)
    }

    /// Whether there is a schema `name`, which may be the system's.
    pub fn has_schema(&self, name: &str) -> bool {
        is_system(name) || self.defined.schemas.all.contains_key(name)
    }

    /// That there is no relation `name`, or not even its schema.
    pub fn no_relation(&self, name: &TableName) -> Error {
        let known = name.schema.as_ref().is_none_or(|s| self.has_schema(s));
        undefined_in("relation", name, known)
    }
}

impl Database {
    /// The schema `name` in the newest catalog and this transaction's own changes.
    pub(crate) async fn schema(&self, txn: &Txn, name: &str) -> Result<Option<Schema>, Error> {
        match SCHEMAS.latest(txn, self.id(), &[text(name)]).await? {
            Some(row) => Ok(read(row)?.1),
            None => Ok((name == PUBLIC).then_some(FIRST)),
        }
    }

    /// The same once it is locked: `KeyShare` for who makes something in it, `Update` for who takes its
    /// name away or gives it.
    async fn hold_schema(
        &self,
        txn: &Txn,
        name: &str,
        mode: LockMode,
    ) -> Result<Option<Schema>, Error> {
        let key = SCHEMAS.key(self.id(), &[text(name)])?;
        txn.lock_object(&key, mode).await?;
        self.schema(txn, name).await
    }

    /// Writes the row of schema `name`, or that there is none.
    fn put_schema(&self, txn: &Txn, name: &str, to: Option<Schema>) -> Result<(), Error> {
        let row = |s: Schema| {
            let open = Datum::Bool(s.open);
            [text(name), id_datum(s.id), id_datum(s.owner), open]
        };
        match to {
            Some(s) => SCHEMAS.put(txn, self.id(), &row(s)),
            // Without a row it is there.
            None if name == PUBLIC => SCHEMAS.put(txn, self.id(), &row(Schema { id: 0, ..FIRST })),
            None => Ok(txn.write(&SCHEMAS.key(self.id(), &[text(name)])?, None)?),
        }
    }

    /// Takes schema `name` away, and its number `id` for good unless that is the first one's.
    fn end_schema(&self, txn: &Txn, name: &str, id: u32) -> Result<(), Error> {
        self.put_schema(txn, name, None)?;
        match id {
            PUBLIC_ID => Ok(()),
            _ => self.mark(txn, id),
        }
    }

    /// Refuses with the error of the first of `named` that is no schema.
    pub(crate) async fn have_schemas(
        &self,
        txn: &Txn,
        named: impl IntoIterator<Item = (&str, SqlError)>,
    ) -> Result<(), Error> {
        for (schema, missing) in named {
            if !is_system(schema) && self.schema(txn, schema).await?.is_none() {
                return Err(missing.into());
            }
        }
        Ok(())
    }

    /// Whether the name of a relation may stand in the schema it is given with, if it is.
    pub(crate) async fn knows_schema(&self, txn: &Txn, name: &TableName) -> Result<bool, Error> {
        Ok(match &name.schema {
            Some(s) if !is_system(s) => self.schema(txn, s).await?.is_some(),
            _ => true,
        })
    }

    /// The error for `name` that no relation has: of its schema, if that is what is missing.
    pub(crate) async fn undefined(&self, txn: &Txn, kind: &str, name: &TableName) -> Error {
        match self.knows_schema(txn, name).await {
            Ok(known) => undefined_in(kind, name, known),
            Err(e) => e,
        }
    }

    /// `RangeVarGetAndCheckCreationNamespace`: where a new relation goes, which nobody drops before
    /// this transaction is over.
    pub(crate) async fn creation_schema(
        &self,
        txn: &Txn,
        table: &TableName,
        path: &[String],
    ) -> Result<String, Error> {
        let mode = LockMode::KeyShare;
        let missing = |message| {
            let mut e = SqlError::new(SqlState::INVALID_SCHEMA_NAME, message);
            e.position = table.position;
            Error::from(e)
        };
        if let Some(s) = &table.schema {
            if is_system(s) {
                return Err(not_in_system(s, &table.name));
            }
            return match self.hold_schema(txn, s, mode).await? {
                Some(_) => Ok(s.clone()),
                None => Err(missing(format!("schema \"{s}\" does not exist"))),
            };
        }
        for s in path {
            if is_system(s) {
                return Err(not_in_system(s, &table.name));
            }
            // One that goes meanwhile is passed over.
            if self.schema(txn, s).await?.is_some()
                && self.hold_schema(txn, s, mode).await?.is_some()
            {
                return Ok(s.clone());
            }
        }
        Err(missing("no schema has been selected to create in".into()))
    }

    /// `CREATE SCHEMA`, but for what is made in it.
    pub async fn create_schema(
        &self,
        txn: &Txn,
        name: &str,
        owner: u32,
        if_not_exists: bool,
    ) -> Result<Option<Notice>, Error> {
        is_free_to_use(name)?;
        let found = self.hold_schema(txn, name, LockMode::Update).await?;
        if found.is_some() || is_system(name) {
            let message = format!("schema \"{name}\" already exists");
            if if_not_exists {
                return Ok(Some(Notice {
                    code: "42P06",
                    message: format!("{message}, skipping"),
                    detail: None,
                }));
            }
            return Err(error(SqlState::DUPLICATE_SCHEMA, message));
        }
        // What extensions have is in the schema of this number, which may have been renamed.
        let is_free = async || {
            let known = Snapshot::newest(txn, self).await?;
            Ok::<_, Error>(known.schema_name(PUBLIC_ID).is_none())
        };
        let id = match name == PUBLIC && is_free().await? {
            true => PUBLIC_ID,
            false => self.take_id(txn)?,
        };
        let open = false;
        self.put_schema(txn, name, Some(Schema { id, owner, open }))?;
        self.bump(txn).await?;
        Ok(None)
    }

    /// `ALTER SCHEMA ... OWNER TO`.
    pub async fn give_schema(&self, txn: &Txn, name: &str, owner: u32) -> Result<(), Error> {
        // Who makes something in it goes on.
        let s = self.changeable(txn, name, LockMode::NoKeyUpdate).await?;
        self.put_schema(txn, name, Some(Schema { owner, ..s }))?;
        self.bump(txn).await
    }

    /// Schema `name`, which this transaction may change from now on.
    async fn changeable(&self, txn: &Txn, name: &str, mode: LockMode) -> Result<Schema, Error> {
        if is_system(name) {
            return Err(SqlError::unsupported("changing a system schema").into());
        }
        let found = self.hold_schema(txn, name, mode).await?;
        found.ok_or_else(|| no_schema(name))
    }

    /// `COMMENT ON SCHEMA` of one that is not the system's: its number, once nobody drops it.
    pub(crate) async fn named_schema(&self, txn: &Txn, name: &str) -> Result<u32, Error> {
        let found = self.hold_schema(txn, name, LockMode::KeyShare).await?;
        found.map(|s| s.id).ok_or_else(|| no_schema(name))
    }

    /// The newest catalog, in which every relation of schema `name`, which is locked, is locked too:
    /// nobody reads or changes one that has gone meanwhile.
    async fn hold_members(&self, txn: &Txn, name: &str) -> Result<Snapshot, Error> {
        let known = Snapshot::newest(txn, self).await?;
        for of in known
            .members(name)
            .filter_map(|id| self.lock_of(&known, id))
        {
            self.lock_whole(txn, of, LockMode::Update).await?;
        }
        Snapshot::newest(txn, self).await
    }
}

/// That nothing is made in a system schema.
fn not_in_system(schema: &str, name: &str) -> Error {
    if schema != "pg_catalog" {
        return SqlError::unsupported("a relation in a system schema").into();
    }
    let e = format!("permission denied to create \"{schema}.{name}\"");
    let e = SqlError::new(SqlState::INSUFFICIENT_PRIVILEGE, e);
    e.with_detail("System catalog modifications are currently disallowed.")
        .into()
}

/// `IsReservedName`.
fn is_free_to_use(name: &str) -> Result<(), Error> {
    if !name.starts_with("pg_") {
        return Ok(());
    }
    let e = format!("unacceptable schema name \"{name}\"");
    let e = SqlError::new(SqlState::RESERVED_NAME, e);
    let detail = "The prefix \"pg_\" is reserved for system schemas.";
    Err(e.with_detail(detail).into())
}

impl Snapshot {
    /// The sequences that columns of table `id` own.
    pub(crate) fn owned_by(&self, id: u32) -> impl Iterator<Item = &Arc<SequenceDef>> {
        let owned = move |s: &&Arc<SequenceDef>| s.owner.as_ref().is_some_and(|o| o.table == id);
        self.sequences().filter(owned)
    }

    /// The tables, sequences and views in schema `name`, the last made first.
    fn members(&self, name: &str) -> impl Iterator<Item = u32> {
        let tables = self.tables().filter(|t| t.def.schema == name);
        let sequences = self.sequences().filter(|s| s.schema == name);
        let views = self.views().filter(|v| v.schema == name);
        let ids = tables.map(|t| t.def.id).chain(sequences.map(|s| s.id));
        let ids: BTreeSet<u32> = ids.chain(views.map(|v| v.id)).collect();
        ids.into_iter().rev()
    }
}
