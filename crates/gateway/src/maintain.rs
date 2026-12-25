//! `VACUUM` and `ANALYZE`, which have nothing to do here (FR-O4), and `LOCK TABLE`.

use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use pscale_sql::bind::{Relation, relation};
use pscale_sql::utility::{Lock, TableLock, TableName, Vacuum};
use pscale_sql::{SqlState, TableDef};
use pscale_store::Txn;
use pscale_txn::LockMode;
use pscale_wire::{PgError, Severity};

use crate::error::{Result, fail};
use crate::see::Seen;
use crate::session::Session;

/// What of the four locks on a table there are (`Database::lock_table`) keeps at least the others out
/// that Postgres's would. Reads take none: they see their snapshot whatever is locked.
fn mode(lock: TableLock) -> LockMode {
    match lock {
        TableLock::AccessShare | TableLock::RowShare => LockMode::KeyShare,
        TableLock::RowExclusive => LockMode::Share,
        TableLock::ShareUpdateExclusive | TableLock::Share | TableLock::ShareRowExclusive => {
            LockMode::NoKeyUpdate
        }
        TableLock::Exclusive | TableLock::AccessExclusive => LockMode::Update,
    }
}

/// How many schemas of `path` come before the one where `name` is a system table or view, if one has
/// it: none for a name with its schema, and for one of `pg_catalog` that `path` does not list.
fn system_at(name: &TableName, path: &[String]) -> Option<usize> {
    let is = |s: &str| {
        pscale_syscat::table(s, &name.name).is_some()
            || pscale_syscat::view(s, &name.name).is_some()
    };
    match &name.schema {
        Some(s) => is(s).then_some(0),
        None if !path.iter().any(|s| s == "pg_catalog") && is("pg_catalog") => Some(0),
        None => path.iter().position(|s| is(s)),
    }
}

/// The first of `columns` that `table` has not, or that is named again.
fn check(table: &TableDef, columns: &[String]) -> Result<()> {
    let has = |name: &str| {
        let mut all = table.columns.iter().filter(|c| !c.is_hidden());
        all.any(|c| *c.name == *name)
    };
    let of = &table.name;
    for (i, name) in columns.iter().enumerate() {
        if !has(name) {
            let e = format!("column \"{name}\" of relation \"{of}\" does not exist");
            return fail(b"42703", e);
        }
        if columns[..i].contains(name) {
            let e = format!("column \"{name}\" of relation \"{of}\" appears more than once");
            return fail(b"42701", e);
        }
    }
    Ok(())
}

impl Session {
    /// The table that `name` is; none if it is a relation of another kind.
    fn table_named(&self, name: &TableName, seen: &Seen) -> Result<Option<Arc<TableDef>>> {
        let schema = name.schema.as_deref().unwrap_or_default();
        let bind = &self.gucs.get().bind;
        match relation(&self.sized(seen), bind, schema, &name.name) {
            Ok(Relation::Table(t)) => Ok(Some(t)),
            Ok(Relation::View(_)) => Ok(None),
            Err(e) if e.code == SqlState::WRONG_OBJECT_TYPE => Ok(None),
            Err(e) if e.code != SqlState::UNDEFINED_TABLE => Err(e.into()),
            Err(_) if self.is_index(name, seen) => Ok(None),
            Err(_) => Err(pscale_catalog::no_relation(name).into()),
        }
    }

    /// Checks what a `VACUUM` or an `ANALYZE` names. Nothing else is left to do: dead rows go with
    /// the merges of files, and sizes are asked of storage as a query is planned.
    pub(crate) async fn vacuum(&mut self, v: &Vacuum, notices: &mut Vec<PgError>) -> Result<()> {
        let mut what = "analyze";
        if v.vacuums {
            self.alone("VACUUM")?;
            what = "vacuum";
        }
        if !v.tables.is_empty() {
            self.check_named(v, what, notices).await?;
        }
        if v.vacuums {
            let e = "VACUUM does nothing here: the space of dead rows is reclaimed by itself";
            notices.push(PgError::new(Severity::Notice, *b"00000", e));
        }
        Ok(())
    }

    async fn check_named(
        &mut self,
        v: &Vacuum,
        what: &str,
        notices: &mut Vec<PgError>,
    ) -> Result<()> {
        let seen = self.see().await?;
        for (name, columns) in &v.tables {
            if let Some(table) = self.table_named(name, &seen)? {
                check(&table, columns)?;
                continue;
            }
            let name = &name.name;
            let e = format!(
                "skipping \"{name}\" --- cannot {what} non-tables or special system tables"
            );
            notices.push(PgError::new(Severity::Warning, *b"01000", e));
        }
        Ok(())
    }

    /// `LOCK TABLE`: before the transaction's snapshot, if it has one and has not taken it yet, so
    /// that it sees what who had the lock has changed.
    pub(crate) async fn lock(&mut self, l: &Lock) -> Result<()> {
        if !self.block.is_shared() {
            return fail(
                b"25P01",
                "LOCK TABLE can only be used in transaction blocks",
            );
        }
        let txn = self.define()?;
        let limits = self.gucs.get().limits;
        if l.nowait {
            let lock = Some(Duration::from_millis(1));
            txn.set_limits(pscale_store::Limits { lock, ..limits });
        }
        let locked = self.lock_all(&txn, l).await;
        txn.set_limits(limits);
        locked
    }

    async fn lock_all(&mut self, txn: &Txn, l: &Lock) -> Result<()> {
        for name in &l.tables {
            let path = &self.gucs.get().bind.search_path;
            // What every database has is never changed, so nobody has to be kept from it. A table of
            // the database's own is meant where its schema comes before.
            let before = system_at(name, path);
            if before == Some(0) {
                continue;
            }
            let own = &path[..before.unwrap_or(path.len())];
            let lock = self.db.data.lock_named(txn, name, own, mode(l.mode));
            let e = match self.stop.unless(pin!(lock)).await {
                Ok(()) => continue,
                Err(e) => e,
            };
            if before.is_some() && e.0.code == *b"42P01" {
                continue;
            }
            if l.nowait && e.0.code == *b"55P03" {
                let named = match &name.schema {
                    Some(schema) => format!("{schema}.{}", name.name),
                    None => name.name.clone(),
                };
                let e = format!("could not obtain lock on relation \"{named}\"");
                return fail(b"55P03", e);
            }
            return Err(e);
        }
        Ok(())
    }
}
