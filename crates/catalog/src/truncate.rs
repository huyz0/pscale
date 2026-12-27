//! `TRUNCATE` (`ExecuteTruncate`). A table of few rows has them deleted, which leaves the catalog and all
//! plans over it as they are, and nothing behind. The rows of any other lie under a new number from now on,
//! as after an `ALTER TABLE` that writes them anew, and so do the entries of its indexes.

use std::collections::BTreeSet;
use std::sync::Arc;

use pscale_sql::utility::{TableName, Truncate};
use pscale_sql::{IndexDef, SequenceDef, SqlError, SqlState};
use pscale_store::{Chunk, Txn};
use pscale_txn::{LockMode, RowOp, RowOps};

use crate::define::{Notice, error};
use crate::key;
use crate::numbers::OwnNumbers;
use crate::relations::Relation;
use crate::snapshot::Snapshot;
use crate::stored::{At, corrupt};
use crate::table::Table;
use crate::{Database, Error};

/// The most rows and index entries of a table that are deleted one by one, and the most bytes of keys.
const FEW: usize = 1000;
const FEW_BYTES: usize = 1 << 20;
/// The most bytes that are read to find that there are few.
const FEW_READ: usize = 4 << 20;

impl Database {
    /// `TRUNCATE`: whether that made a new version of the catalog. `in_use` tells of a table with deferred
    /// checks left to be made. `notices` are the client's even when it fails.
    pub async fn truncate(
        &self,
        txn: &Txn,
        t: &Truncate,
        path: &[String],
        own: &OwnNumbers,
        in_use: &(dyn Fn(u32) -> bool + Sync),
        notices: &mut Vec<Notice>,
    ) -> Result<bool, Error> {
        let mut all = Vec::with_capacity(t.names.len());
        for name in &t.names {
            let found = self.find_and_lock(txn, name, path, LockMode::Update);
            let Some(found) = found.await? else {
                return Err(self.undefined(txn, "relation", name).await);
            };
            is_table(&found, name)?;
            is_free(found.id, &name.name, in_use)?;
            if name.only && self.table(txn, found.id).await?.is_divided() {
                let e = "cannot truncate only a partitioned table";
                let hint = "Do not specify the ONLY keyword, or use TRUNCATE ONLY on the partitions directly.";
                let e = SqlError::new(SqlState::WRONG_OBJECT_TYPE, e);
                return Err(e.with_hint(hint).into());
            }
            if !all.contains(&found.id) {
                all.push(found.id);
            }
        }
        self.referring(txn, &mut all, t.cascade, in_use, notices)
            .await?;
        self.with_parts(txn, &mut all).await?;
        let mut changed = false;
        if t.restart {
            for id in &all {
                changed |= self.restart_owned(txn, *id, own).await?;
            }
        }
        for id in &all {
            let table = self.table(txn, *id).await?;
            if table.is_divided() {
                continue;
            }
            if self.delete_few(txn, &table).await? {
                continue;
            }
            self.take_away(txn, &table)?;
            self.rows_anew(txn, &table, usize::MAX).await?;
            for i in &table.indexes {
                self.index_anew(txn, &table, i).await?;
            }
            self.fence(txn, (*id, table.group)).await?;
            changed = true;
        }
        if changed {
            self.bump(txn).await?;
        }
        Ok(changed)
    }

    /// Adds the tables with foreign keys to those in `all` (`heap_truncate_find_FKs`), locked, if it is to
    /// `cascade`; else there may be none (`heap_truncate_check_FKs`).
    async fn referring(
        &self,
        txn: &Txn,
        all: &mut Vec<u32>,
        cascade: bool,
        in_use: &(dyn Fn(u32) -> bool + Sync),
        notices: &mut Vec<Notice>,
    ) -> Result<(), Error> {
        loop {
            let known = Box::pin(Snapshot::newest(txn, self)).await?;
            let refers = |k: &&Arc<_>| is_new(k, all);
            if !cascade {
                // Told of the first in the order in which the tables were named, then by age.
                let table = |id| known.by_id(id).ok_or_else(corrupt);
                let mut broken = Vec::new();
                for k in known.foreign().filter(refers) {
                    broken.push((table(k.table)?, table(k.of)?));
                }
                broken.sort_by_key(|(t, of)| (all.iter().position(|a| *a == of.def.id), t.def.id));
                let Some((from, of)) = broken.first() else {
                    return Ok(());
                };
                let (from, of) = (&from.def.name, &of.def.name);
                let e = "cannot truncate a table referenced in a foreign key constraint";
                return Err(SqlError::new(SqlState::FEATURE_NOT_SUPPORTED, e)
                    .with_detail(format!("Table \"{from}\" references \"{of}\"."))
                    .with_hint(format!(
                        "Truncate table \"{from}\" at the same time, or use TRUNCATE ... CASCADE."
                    ))
                    .into());
            }
            let more: BTreeSet<u32> = known.foreign().filter(refers).map(|k| k.table).collect();
            if more.is_empty() {
                return Ok(());
            }
            for id in more {
                let group = known.by_id(id).ok_or_else(corrupt)?.group;
                self.lock_whole(txn, (id, group), LockMode::Update).await?;
                // It may have gone while its lock was waited for.
                let known = Box::pin(Snapshot::newest(txn, self)).await?;
                if let Some(t) = known.by_id(id) {
                    let e = format!("truncate cascades to table \"{}\"", t.def.name);
                    notices.push(Notice::plain(e));
                    is_free(id, &t.def.name, in_use)?;
                    all.push(id);
                }
            }
        }
    }

    /// `RESTART IDENTITY`: the sequences that columns of table `id` own begin again, unless this is undone.
    async fn restart_owned(&self, txn: &Txn, id: u32, own: &OwnNumbers) -> Result<bool, Error> {
        let owned = async || Snapshot::load(txn, self, At::Latest, Some(id), 0).await;
        for s in owned().await?.sequences() {
            self.lock_table(txn, (s.id, self.home()), LockMode::Update)
                .await?;
        }
        // One may have been changed meanwhile.
        let all: Vec<SequenceDef> = owned().await?.sequences().map(|s| (**s).clone()).collect();
        for s in &all {
            self.restart(txn, s.clone(), own).await?;
        }
        Ok(!all.is_empty())
    }

    /// To who has read of the rows of `table` or of its indexes, they are deleted.
    pub(crate) fn take_away(&self, txn: &Txn, table: &Table) -> Result<(), Error> {
        if self.is_spread() {
            // The keys that are written as their numbers go say so.
            return Ok(());
        }
        for id in numbers(table)? {
            let mut prefix = Vec::with_capacity(key::PREFIX);
            key::begin(&mut prefix, self.id(), table.def.id, id);
            txn.empty(&prefix)?;
        }
        Ok(())
    }

    /// Deletes the rows of `table`, and the entries of its indexes, if there are few.
    pub(crate) async fn delete_few(&self, txn: &Txn, table: &Table) -> Result<bool, Error> {
        let at = txn.at_all(table.groups(), Vec::new).await?;
        let mut ops = RowOps::default();
        let mut read = 0;
        for id in numbers(table)? {
            let mut chunk = Chunk::new();
            let mut prefix = Vec::with_capacity(key::PREFIX);
            key::begin(&mut prefix, self.id(), table.def.id, id);
            let (start, end) = key::all(&prefix);
            loop {
                let (start, end) = (start.as_ref(), end.as_ref());
                at.scan_latest(start.map(|v| &**v), end.map(|v| &**v), &mut chunk)
                    .await?;
                read += chunk.bytes();
                if read > FEW_READ {
                    return Ok(false);
                }
                for i in 0..chunk.len() {
                    ops.push(RowOp::Delete(chunk.row(i).0));
                    if ops.len() > FEW || ops.bytes() > FEW_BYTES {
                        return Ok(false);
                    }
                }
                if !chunk.more() {
                    break;
                }
            }
        }
        // The table is locked, so none has to be waited for.
        let (done, r) = at.run_rows(txn.look().await?, &ops, 0).await;
        r?;
        match done == ops.len() {
            true => Ok(true),
            false => Err(SqlError::internal("a row of a locked table is held").into()),
        }
    }
}

/// Whether a table that is not in `all` refers by `k` to one that is.
fn is_new(k: &pscale_sql::foreign::ForeignKey, all: &[u32]) -> bool {
    all.contains(&k.of) && !all.contains(&k.table)
}

/// The numbers that the rows of `table` and the entries of its indexes lie under.
fn numbers(table: &Table) -> Result<impl Iterator<Item = u32>, Error> {
    let rows = table.rows.stored_under()?;
    Ok(std::iter::once(rows).chain(table.indexes.iter().map(IndexDef::stored_under)))
}

/// `truncate_check_activity`: nothing is left to be done about the rows of table `id`.
fn is_free(id: u32, name: &str, in_use: &(dyn Fn(u32) -> bool + Sync)) -> Result<(), Error> {
    match in_use(id) {
        false => Ok(()),
        true => {
            let e = format!("cannot TRUNCATE \"{name}\" because it has pending trigger events");
            Err(error(SqlState::OBJECT_IN_USE, e))
        }
    }
}

/// `truncate_check_rel`.
fn is_table(found: &Relation, name: &TableName) -> Result<(), Error> {
    match found.is_table() {
        true => Ok(()),
        false => {
            let e = format!("\"{}\" is not a table", name.name);
            Err(error(SqlState::WRONG_OBJECT_TYPE, e))
        }
    }
}
