//! Locks on named objects (a table, a relation name) and the writes they guard.
//!
//! They stand for Postgres's heavyweight locks: they ignore the snapshot, because Postgres reads
//! its catalogs at a fresh one, and are granted in arrival order, so writers that overlap for
//! ever cannot starve a waiting DDL.

use super::{Engine, INDEX_PREFIX};
use crate::{LockMode, Step, TxnError, TxnId};

impl Engine {
    /// Locks the object `key` in `mode`, waiting behind conflicting holders and conflicting
    /// requests made earlier, unless `id` already holds the key.
    pub fn lock_object(
        &mut self,
        id: TxnId,
        key: &[u8],
        mode: LockMode,
    ) -> Result<Step<()>, TxnError> {
        self.lock_object_as((id, false), key, mode)
    }

    /// The same, but if `aside`, requests that come later pass this one while it waits: for one that would
    /// keep a transaction waiting for which it waits elsewhere. It may wait for ever.
    pub fn lock_object_as(
        &mut self,
        (id, aside): (TxnId, bool),
        key: &[u8],
        mode: LockMode,
    ) -> Result<Step<()>, TxnError> {
        self.active(id)?;
        let at = self.keys.enter(key);
        if let Some(blocker) = self.keys[at].locks.queued_blocker(id, mode) {
            return Ok(self.wait_as((id, aside), at, mode, blocker));
        }
        self.stop_waiting(id, at, mode);
        self.hold(id, at, mode)?;
        Ok(Step::Done(()))
    }

    /// Locks the object `key` in `mode` if [`Engine::lock_object`] need not wait: whether it did.
    pub fn try_lock_object(
        &mut self,
        id: TxnId,
        key: &[u8],
        mode: LockMode,
    ) -> Result<bool, TxnError> {
        self.active(id)?;
        let blocker =
            { self.keys.find(key) }.and_then(|at| self.keys[at].locks.queued_blocker(id, mode));
        Ok(match blocker {
            Some(_) => false,
            None => self.lock_object(id, key, mode)?.done().is_some(),
        })
    }

    /// Writes `key` past the snapshot check, without a lock of its own: an index entry, whose
    /// row's lock already decided the conflict, or a catalog row under its object's lock. The
    /// newest commit wins where nothing guards the key (the catalog's version row). Rewriting or
    /// deleting a unique index's entry takes [`Engine::lock_object`] on it first, so an insert of
    /// the same key waits for this transaction.
    pub fn write_derived(
        &mut self,
        id: TxnId,
        key: &[u8],
        value: Option<&[u8]>,
    ) -> Result<(), TxnError> {
        self.writable(id)?;
        if self.is_ssi(id) || self.remembers(id) {
            // SSI tracks a transaction from its snapshot, and its age is in its prepare.
            self.snapshot(id)?;
        }
        self.check_size(id, key, value)?;
        if key.len() == INDEX_PREFIX && !value.is_some_and(pscale_sst::over::is_gone) {
            self.active(id)?.drops = true;
        }
        let at = self.keys.enter(key);
        self.put(id, at, key, value)
    }

    /// Writes `key` unless `id` wrote a value there before, and says whether it did: a row, or an entry of an
    /// index, that nobody else can lock or write before `id` commits, since its table is locked or not
    /// known yet. Whoever reads waits for the commit as ever. Many cost least in rising order.
    pub fn write_fresh(&mut self, id: TxnId, key: &[u8], value: &[u8]) -> Result<bool, TxnError> {
        self.writable(id)?;
        let slot = self.keys.find(key).map(|at| &self.keys[at]);
        let own = self.own_newest(id, slot, key);
        let own = own.and_then(|at| self.txns[&id].writes.get_at(at, usize::MAX));
        if own.is_some_and(|v| v.is_some()) {
            return Ok(false);
        }
        let known = own.is_some() || slot.is_some() || key.len() == INDEX_PREFIX;
        // Other groups' snapshots may be ahead of what becomes of a part of a transaction.
        let shared = self.is_ssi(id) || self.txns[&id].opts.spread.is_some();
        if known || shared {
            self.write_derived(id, key, Some(value))?;
            return Ok(true);
        }
        self.check_size(id, key, Some(value))?;
        if self.active(id)?.writes.put_fresh(key, value) {
            self.charge(id)?;
        } else {
            self.write_derived(id, key, Some(value))?;
        }
        Ok(true)
    }

    /// Notes that `id` drops the index whose keys all begin with `index`, of the table whose rows' begin
    /// with `rows` and which it has locked against everybody: what SERIALIZABLE transactions read of
    /// it counts as read of the rows. Called after the catalog's writes, with which it is undone. In a spread
    /// database the write of [`INDEX_PREFIX`] says so.
    pub fn drop_index(&mut self, id: TxnId, index: &[u8], rows: &[u8]) -> Result<(), TxnError> {
        self.writable(id)?;
        let writes = self.txns[&id].writes.len();
        if self.ssi.drop_index((id, writes), index, rows).is_err() {
            return Err(self.fail(id, TxnError::OutOfPredicateLocks));
        }
        Ok(())
    }

    /// Notes that `id` takes away all rows, or entries, whose keys begin with `prefix`, of a table that it has
    /// locked against everybody, as if it had deleted each (`CheckTableForSerializableConflictIn`). In a
    /// spread database the write of [`INDEX_PREFIX`] says so.
    pub fn empty(&mut self, id: TxnId, prefix: &[u8]) -> Result<(), TxnError> {
        self.writable(id)?;
        if self.is_ssi(id) || self.remembers(id) {
            self.snapshot(id)?;
        }
        let readers = self.ssi.readers_under(prefix);
        let pairs: Vec<(TxnId, TxnId)> = readers.into_iter().map(|r| (r, id)).collect();
        self.edges(id, &pairs)
    }

    /// Minds that `key`, read by serializable `id`, may be of an index dropped since its statement was
    /// planned.
    #[inline]
    pub(super) fn read_dropped(&mut self, id: TxnId, key: &[u8]) -> Result<(), TxnError> {
        let Some(d) = self.ssi.dropped(key) else {
            return Ok(());
        };
        let (by, at) = (d.by, d.at);
        if let Some(at) = at {
            // Others may have written rows since, whose writes the index does not show.
            let since = self.txns[&id].snapshot.is_none_or(|s| at > s);
            return match since {
                true => Err(self.fail(id, TxnError::SerializationFailure)),
                false => Ok(()),
            };
        }
        if self.ssi.read_dropped(id, key).is_err() {
            return Err(self.fail(id, TxnError::OutOfPredicateLocks));
        }
        // Nobody else writes the table meanwhile.
        self.edges(id, &[(id, by)])
    }

    /// Fails the transaction as an error in a statement does: under a savepoint only the
    /// innermost subtransaction's writes and locks go. Ends a wait the session gave up
    /// (`lock_timeout`, a cancel).
    pub fn fail_statement(&mut self, id: TxnId) {
        if self.active(id).is_ok() {
            // The caller reports its own error; this one only marks the state.
            let _ = self.fail(id, TxnError::InFailedTransaction);
        }
    }

    /// Checks that `id` is open and may write.
    pub(super) fn writable(&mut self, id: TxnId) -> Result<(), TxnError> {
        if self.active(id)?.opts.read_only {
            return Err(self.fail(id, TxnError::ReadOnlyTransaction));
        }
        Ok(())
    }
}
