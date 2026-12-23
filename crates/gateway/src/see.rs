//! What a statement sees: the lock it takes first, its view and the catalog there.

use std::pin::pin;
use std::sync::{Arc, PoisonError};

use pscale_catalog::Snapshot;
use pscale_sql::plan::Program;
use pscale_store::Txn;
use pscale_txn::{LockMode, View};

use crate::error::Result;
use crate::portal::Plan;
use crate::run::Text;
use crate::session::Session;

/// What a statement reads: its transaction, its view and the catalog there.
pub(crate) struct Seen {
    pub(crate) txn: Arc<Txn>,
    pub(crate) view: View,
    pub(crate) catalog: Arc<Snapshot>,
}

impl Session {
    /// What a statement that begins now sees.
    pub(crate) async fn see(&mut self) -> Result<Seen> {
        self.look(None).await
    }

    /// Locks table `lock` in its group for a write of its rows if there is one, then starts a
    /// statement.
    async fn look(&mut self, lock: Option<(u32, u64)>) -> Result<Seen> {
        self.keep_last()?;
        let (db, limits) = (&self.db.data, self.gucs.get().limits);
        let (elsewhere, here) = match lock {
            Some((_, group)) if group != db.home() => (lock, None),
            _ => (None, lock),
        };
        if let Some(table) = elsewhere {
            let txn = self.block.txn(db, limits)?;
            let lock = Box::pin(db.lock_table(&txn, table, LockMode::Share));
            self.stop.unless(pin!(lock)).await?;
        }
        let lock = here.map(|(id, _)| (id, LockMode::Share));
        let (txn, sight) = self.block.txn_with(db, limits, lock)?;
        let sight = match sight {
            Some(s) => s,
            None => self.stop.unless(pin!(db.start(&txn, lock))).await?,
        };
        let one = self.block.one_snapshot();
        let catalog = match self.block.catalog.known(db, sight, one) {
            Some(c) => c,
            // Boxed, or every statement would have room for reading a catalog.
            None => {
                let read = Box::pin(self.block.catalog.at(db, &txn, sight, one));
                self.stop.unless(pin!(read)).await?
            }
        };
        let view = sight.view;
        Ok(Seen { txn, view, catalog })
    }

    /// [`see`](Self::see) for a prepared write, with its table locked first: what it locks is known
    /// before the catalog is read, and need not be read twice. `None` for anything else, and where
    /// Postgres looks first: with one snapshot for the transaction, or if it may not write.
    pub(crate) async fn lock_and_see(&mut self, text: Text<'_>) -> Result<Option<(Seen, u64)>> {
        let Text::Prepared(p, _) = text else {
            return Ok(None);
        };
        let bind = &self.gucs.get().bind;
        let written = |p: &Plan| match p.prepared.program() {
            Ok((Program::Write(w), _)) if p.prepared.is_planned_under(bind) => Some(w.table.id),
            _ => None,
        };
        let id = written(&p.lock().unwrap_or_else(PoisonError::into_inner));
        // One that this transaction made may have no group known here.
        let group = |id: &u64| self.db.data.known_group(*id as u32);
        let Some((id, group)) = id.and_then(|id| Some((id, group(&id)?))) else {
            return Ok(None);
        };
        if self.block.one_snapshot() || self.block.modes().read_only {
            return Ok(None);
        }
        Ok(Some((self.look(Some((id as u32, group))).await?, id)))
    }
}
