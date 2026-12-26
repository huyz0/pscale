//! How the store's transaction of a block begins.

use std::sync::Arc;

use pscale_catalog::Database;
use pscale_store::{Limits, Sight, Txn};
use pscale_txn::{BeginOptions, LockMode};
use pscale_wire::PgError;

use super::{Block, State, isolation, no_transaction};
use crate::error::Result;

impl Block {
    /// The store's transaction, if a statement needed it.
    pub(crate) fn begun(&self) -> Option<&Arc<Txn>> {
        self.txn.as_ref()
    }

    /// The store's transaction, begun now if no statement needed it yet.
    pub(crate) fn txn(&mut self, db: &Database, limits: Limits) -> Result<Arc<Txn>> {
        if let Some(t) = &self.txn {
            return Ok(Arc::clone(t));
        }
        let (opts, limits) = self.begins(db, limits);
        let txn = Arc::new(db.store().begin(opts, limits)?);
        for s in &mut self.savepoints {
            s.handle = Some(txn.savepoint()?);
        }
        self.txn = Some(Arc::clone(&txn));
        Ok(txn)
    }

    fn begins(&self, db: &Database, limits: Limits) -> (BeginOptions, Limits) {
        let mut opts = BeginOptions::new(isolation(self.modes.level));
        // RELEASE goes back to the mode from before its savepoint.
        let outer = self.savepoints.iter().all(|s| s.modes.read_only);
        opts.spread = db.is_spread().then(|| db.id());
        opts.read_only = self.modes.read_only && outer;
        let session = Some(self.session);
        (opts, Limits { session, ..limits })
    }

    /// [`txn`](Self::txn) for a statement that begins, and what it sees if the transaction
    /// begins with it.
    pub(crate) fn txn_with(
        &mut self,
        db: &Database,
        limits: Limits,
        lock: Option<(u32, LockMode)>,
    ) -> Result<(Arc<Txn>, Option<Sight>)> {
        if self.txn.is_some() || !self.savepoints.is_empty() {
            return Ok((self.txn(db, limits)?, None));
        }
        let (opts, limits) = self.begins(db, limits);
        let (txn, sight) = db.begin_with(opts, limits, lock)?;
        let txn = Arc::new(txn);
        self.txn = Some(Arc::clone(&txn));
        Ok((txn, sight))
    }

    /// Whether the transaction ends with the statement, and not with a command.
    pub(crate) fn ends_itself(&self) -> bool {
        matches!(self.state, State::Single | State::Implicit)
    }

    /// `IsTransactionBlock`: whether later statements belong to it.
    pub(crate) fn is_shared(&self) -> bool {
        matches!(self.state, State::Implicit | State::Block | State::Failed)
    }

    /// The warning about a `COMMIT` that ends no block.
    pub(crate) fn end_needless(&self) -> Option<PgError> {
        let in_block = matches!(self.state, State::Block | State::Failed);
        (!in_block).then(no_transaction)
    }
}
