//! What gives relations another schema: `ALTER SCHEMA ... RENAME` and `ALTER ... SET SCHEMA`.

use pscale_sql::utility::{Kind as Called, SetSchema, TableName};
use pscale_sql::{SequenceDef, SqlError, SqlState, ViewDef};
use pscale_store::Txn;
use pscale_txn::LockMode;

use super::{is_free_to_use, is_system};
use crate::alter::not_a;
use crate::define::{Notice, error};
use crate::relations::{Kind, VIEW, as_table};
use crate::remove::skipped;
use crate::snapshot::Snapshot;
use crate::stored::corrupt;
use crate::table::Table;
use crate::{Database, Error};

impl Database {
    /// `ALTER SCHEMA ... RENAME`. A relation is found by the name of its schema, so each is written
    /// again, and is waited for as it is not in Postgres.
    pub async fn rename_schema(&self, txn: &Txn, from: &str, to: &str) -> Result<(), Error> {
        let old = self.changeable(txn, from, LockMode::Update).await?;
        let taken = self.hold_schema(txn, to, LockMode::Update).await?;
        if taken.is_some() || is_system(to) {
            let e = format!("schema \"{to}\" already exists");
            return Err(error(SqlState::DUPLICATE_SCHEMA, e));
        }
        is_free_to_use(to)?;
        let known = self.hold_members(txn, from).await?;
        self.put_schema(txn, from, None)?;
        self.put_schema(txn, to, Some(old))?;
        for id in known.members(from) {
            self.move_relation(txn, &known, id, to).await?;
        }
        self.bump(txn).await
    }

    /// `ALTER ... SET SCHEMA`.
    pub async fn set_schema(
        &self,
        txn: &Txn,
        s: &SetSchema,
        path: &[String],
    ) -> Result<Option<Notice>, Error> {
        let name = &s.relation;
        let found = self.find_and_lock(txn, name, path, LockMode::Update);
        let Some(found) = found.await? else {
            if s.if_exists {
                return Ok(Some(skipped(name)));
            }
            return Err(self.undefined(txn, "relation", name).await);
        };
        match (s.of, found.kind()) {
            (Called::Sequence, k) if k != Kind::Sequence => return Err(not_a(name, "a sequence")),
            (Called::View, k) if k != Kind::View => return Err(not_a(name, "a view")),
            (Called::Materialized, k) if k != Kind::Materialized => {
                return Err(not_a(name, "a materialized view"));
            }
            (_, Kind::Index) => {
                let e = format!("cannot change schema of index \"{}\"", name.name);
                return Err(SqlError::new(SqlState::WRONG_OBJECT_TYPE, e)
                    .with_hint("Change the schema of the table instead.")
                    .into());
            }
            _ => {}
        }
        let mut known = Snapshot::newest(txn, self).await?;
        if let Some(q) = known.sequence_by_id(found.id)
            && let Some(o) = &q.owner
        {
            let table = &known.by_id(o.table).ok_or_else(corrupt)?.def.name;
            let e = "cannot move an owned sequence into another schema";
            let on = format!("Sequence \"{}\" is linked to table \"{table}\".", q.name);
            return Err(SqlError::new(SqlState::FEATURE_NOT_SUPPORTED, e)
                .with_detail(on)
                .into());
        }
        if is_system(&s.to) {
            return Err(SqlError::unsupported("a relation in a system schema").into());
        }
        let to = TableName {
            schema: Some(s.to.clone()),
            position: None,
            ..name.clone()
        };
        let to = self.creation_schema(txn, &to, path).await?;
        if to == found.schema {
            return Ok(None);
        }
        let owned: Vec<u32> = known.owned_by(found.id).map(|q| q.id).collect();
        if !owned.is_empty() {
            for id in owned {
                self.lock_table(txn, (id, self.home()), LockMode::Update)
                    .await?;
            }
            known = Snapshot::newest(txn, self).await?;
        }
        self.move_relation(txn, &known, found.id, &to).await?;
        self.bump(txn).await?;
        Ok(None)
    }

    /// Writes relation `id` with all it has as one of schema `to`. A sequence that a table owns goes with
    /// that alone.
    async fn move_relation(
        &self,
        txn: &Txn,
        known: &Snapshot,
        id: u32,
        to: &str,
    ) -> Result<(), Error> {
        if let Some(v) = known.view_with(id) {
            self.move_name(txn, (&v.schema, to), &v.name, (id, VIEW))
                .await?;
            let schema = to.to_string();
            return self.put_view(
                txn,
                &ViewDef {
                    schema,
                    ..(**v).clone()
                },
            );
        }
        if let Some(s) = known.sequence_by_id(id) {
            return match &s.owner {
                Some(_) => Ok(()),
                None => self.move_sequence(txn, s, to).await,
            };
        }
        let table = known.by_id(id).ok_or_else(corrupt)?;
        let def = &table.def;
        for (id, name) in names_of(table) {
            let of = as_table(def.id, def.is_materialized() && id == def.id);
            self.move_name(txn, (&def.schema, to), name, (id, of))
                .await?;
        }
        self.put_table(
            txn,
            (id, to, &def.name),
            def.columns.len(),
            (
                table.primary_key_id,
                table.primary_key_name.as_deref(),
                &table.rows.primary_key,
            ),
        )?;
        for s in known.owned_by(id) {
            self.move_sequence(txn, s, to).await?;
        }
        self.fence(txn, (id, table.group)).await
    }

    async fn move_sequence(&self, txn: &Txn, s: &SequenceDef, to: &str) -> Result<(), Error> {
        self.move_name(txn, (&s.schema, to), &s.name, (s.id, 0))
            .await?;
        let schema = to.to_string();
        self.put_sequence(
            txn,
            &SequenceDef {
                schema,
                ..s.clone()
            },
            s.owner,
        )
    }

    async fn move_name(
        &self,
        txn: &Txn,
        (from, to): (&str, &str),
        name: &str,
        (id, table): (u32, u32),
    ) -> Result<(), Error> {
        if !self.claim(txn, to, name, id, table).await? {
            let e = format!("relation \"{name}\" already exists in schema \"{to}\"");
            return Err(error(SqlState::DUPLICATE_TABLE, e));
        }
        self.release(txn, from, name).await
    }
}

/// The table's name and those of its indexes, with their numbers.
fn names_of(table: &Table) -> impl Iterator<Item = (u32, &str)> {
    let key = table.primary_key_id.zip(table.primary_key_name.as_deref());
    let indexes = table.indexes.iter().map(|i| (i.id, &*i.name));
    let searches = table.searches.iter().map(|i| (i.id, &*i.name));
    let own = std::iter::once((table.def.id, &*table.def.name));
    own.chain(key).chain(indexes).chain(searches)
}
