//! Where a session's transaction stands, as `xact.c`'s blocks do.
//!
//! The store's transaction begins with the first statement that reads or writes, so until then
//! its isolation level may still change and an empty block costs nothing.

use std::sync::Arc;

use pscale_catalog::TxnCatalog;
use pscale_exec::memory::Reservation;
use pscale_sql::utility::{Level, Mode};
use pscale_store::{Ended, Limits, Store, Txn};
use pscale_txn::{BeginOptions, Isolation};
use pscale_wire::{PgError, Severity, TxStatus};

use crate::error::{Result, fail};
use crate::guc::{Derived, Gucs, Saved};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// No transaction.
    Idle,
    /// A statement's own, or an extended batch's until its `Sync`.
    Single,
    /// The block that several statements of one message share.
    Implicit,
    /// After `BEGIN`.
    Block,
    /// A block in which a statement failed.
    Failed,
}

/// A transaction's modes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Modes {
    pub(crate) level: Level,
    pub(crate) read_only: bool,
    pub(crate) deferrable: bool,
}

/// The name of an isolation level.
pub(crate) fn level_name(level: Level) -> &'static str {
    match level {
        Level::ReadUncommitted => "read uncommitted",
        Level::ReadCommitted => "read committed",
        Level::RepeatableRead => "repeatable read",
        Level::Serializable => "serializable",
    }
}

fn isolation(level: Level) -> Isolation {
    match level {
        Level::ReadUncommitted | Level::ReadCommitted => Isolation::ReadCommitted,
        Level::RepeatableRead => Isolation::RepeatableRead,
        Level::Serializable => Isolation::Serializable,
    }
}

impl Modes {
    fn of(d: &Derived) -> Self {
        Modes {
            level: d.level,
            read_only: d.read_only,
            deferrable: d.deferrable,
        }
    }
}

struct Savepoint {
    name: String,
    /// The store's, once the store has the transaction.
    handle: Option<u32>,
    gucs: Saved,
    modes: Modes,
    /// The statements up to here stay when it is rolled back to.
    mark: u64,
    /// Its part of the session's memory.
    _held: Reservation,
}

/// When a portal was made: it lives until its transaction ends or that point is undone.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Mark(u64);

/// The session's transaction.
pub(crate) struct Block {
    state: State,
    txn: Option<Arc<Txn>>,
    /// The catalog as it sees it.
    pub(crate) catalog: TxnCatalog,
    modes: Modes,
    /// Its start, as microseconds since 2000-01-01.
    now: i64,
    before: Option<Saved>,
    savepoints: Vec<Savepoint>,
    /// The session's number, by which the store tells it from others.
    session: u64,
    /// Counts what portals can outlive: never goes back.
    clock: u64,
    /// The transaction's first count, and the ranges that `ROLLBACK TO` undid.
    first: u64,
    undone: Vec<(u64, u64)>,
    /// The range whose portals a failed block has forgotten.
    lost: (u64, u64),
}

fn warning(code: &[u8; 5], message: &'static str) -> PgError {
    PgError::new(Severity::Warning, *code, message)
}

fn no_transaction() -> PgError {
    warning(b"25P01", "there is no transaction in progress")
}

const ACTIVE: &[u8; 5] = b"25001";

impl Block {
    pub(crate) fn new(session: u64) -> Self {
        Block {
            state: State::Idle,
            txn: None,
            catalog: TxnCatalog::default(),
            modes: Modes {
                level: Level::ReadCommitted,
                read_only: false,
                deferrable: false,
            },
            now: 0,
            before: None,
            savepoints: Vec::new(),
            clock: 0,
            session,
            first: 0,
            undone: Vec::new(),
            lost: (0, 0),
        }
    }

    pub(crate) fn status(&self) -> TxStatus {
        match self.state {
            State::Idle | State::Single | State::Implicit => TxStatus::Idle,
            State::Block => TxStatus::InBlock,
            State::Failed => TxStatus::Failed,
        }
    }

    pub(crate) fn is_failed(&self) -> bool {
        self.state == State::Failed
    }

    /// Whether the transaction ends with the statement, and not with a command.
    pub(crate) fn ends_itself(&self) -> bool {
        matches!(self.state, State::Single | State::Implicit)
    }

    /// `IsTransactionBlock`: whether later statements belong to it.
    pub(crate) fn is_shared(&self) -> bool {
        matches!(self.state, State::Implicit | State::Block | State::Failed)
    }

    pub(crate) fn modes(&self) -> &Modes {
        &self.modes
    }

    pub(crate) fn now(&self) -> i64 {
        self.now
    }

    /// Whether the failure of the block took what was made at `mark`: all since the newest
    /// savepoint. Postgres forgets what those portals run (`AtSubAbort_Portals`), so not even a
    /// `ROLLBACK` among them runs any more.
    pub(crate) fn has_lost(&self, mark: Mark) -> bool {
        self.state == State::Failed && (self.lost.0..=self.lost.1).contains(&mark.0)
    }

    /// Refuses a statement in a failed block.
    pub(crate) fn check_failed(&self) -> Result<()> {
        if self.state != State::Failed {
            return Ok(());
        }
        fail(
            b"25P02",
            "current transaction is aborted, commands ignored until end of transaction block",
        )
    }

    /// `StartTransactionCommand`: a statement begins at `now`.
    pub(crate) fn enter(&mut self, gucs: &Gucs, now: impl FnOnce() -> i64) {
        if self.state == State::Idle {
            self.start(State::Single, Modes::of(gucs.get()), gucs, now());
        }
    }

    fn start(&mut self, state: State, modes: Modes, gucs: &Gucs, now: i64) {
        self.state = state;
        self.modes = modes;
        self.now = now;
        self.before = Some(gucs.save());
        self.clock += 1;
        self.first = self.clock;
    }

    /// `BeginImplicitTransactionBlock`: another statement of the same message shares it.
    pub(crate) fn share(&mut self) {
        if self.state == State::Single {
            self.state = State::Implicit;
        }
    }

    /// The store's transaction, begun now if no statement needed it yet.
    pub(crate) fn txn(&mut self, store: &Store, limits: Limits) -> Result<Arc<Txn>> {
        if let Some(t) = &self.txn {
            return Ok(Arc::clone(t));
        }
        let mut opts = BeginOptions::new(isolation(self.modes.level));
        // RELEASE goes back to the mode from before its savepoint.
        let outer = self.savepoints.iter().all(|s| s.modes.read_only);
        opts.read_only = self.modes.read_only && outer;
        let session = Some(self.session);
        let txn = Arc::new(store.begin(opts, Limits { session, ..limits })?);
        for s in &mut self.savepoints {
            s.handle = Some(txn.savepoint()?);
        }
        self.txn = Some(Arc::clone(&txn));
        Ok(txn)
    }

    /// The store's transaction, if a statement needed it.
    pub(crate) fn begun(&self) -> Option<&Arc<Txn>> {
        self.txn.as_ref()
    }

    /// Whether its statements all see one snapshot.
    pub(crate) fn one_snapshot(&self) -> bool {
        isolation(self.modes.level) != Isolation::ReadCommitted
    }

    /// A mark for a portal made now.
    pub(crate) fn mark(&mut self) -> Mark {
        self.clock += 1;
        Mark(self.clock)
    }

    /// Whether what was made at `mark` is still there.
    pub(crate) fn has(&self, mark: Mark) -> bool {
        self.state != State::Idle
            && mark.0 >= self.first
            && !self.undone.iter().any(|(a, b)| (*a..=*b).contains(&mark.0))
    }

    /// `BEGIN`.
    pub(crate) fn begin(&mut self, modes: &[Mode]) -> Result<Option<PgError>> {
        let notice = match self.state {
            State::Block => Some(warning(
                ACTIVE,
                "there is already a transaction in progress",
            )),
            _ => {
                self.state = State::Block;
                None
            }
        };
        self.set_modes(modes)?;
        Ok(notice)
    }

    /// `SET TRANSACTION`, with `check_transaction_isolation`'s rules and its neighbours'.
    pub(crate) fn set_modes(&mut self, modes: &[Mode]) -> Result<()> {
        let (queried, nested) = (self.txn.is_some(), !self.savepoints.is_empty());
        for m in modes {
            match *m {
                Mode::Isolation(level) => {
                    if level != self.modes.level && queried {
                        let e = "SET TRANSACTION ISOLATION LEVEL must be called before any query";
                        return fail(ACTIVE, e);
                    }
                    if level != self.modes.level && nested {
                        let e = "SET TRANSACTION ISOLATION LEVEL must not be called in a subtransaction";
                        return fail(ACTIVE, e);
                    }
                    self.modes.level = level;
                }
                Mode::ReadOnly(read_only) => {
                    if self.modes.read_only && !read_only {
                        if nested {
                            let e = "cannot set transaction read-write mode inside a read-only transaction";
                            return fail(ACTIVE, e);
                        }
                        if queried {
                            let e = "transaction read-write mode must be set before any query";
                            return fail(ACTIVE, e);
                        }
                    }
                    self.modes.read_only = read_only;
                }
                Mode::Deferrable(deferrable) => {
                    if nested {
                        let e = "SET TRANSACTION [NOT] DEFERRABLE cannot be called within a subtransaction";
                        return fail(ACTIVE, e);
                    }
                    if queried {
                        let e = "SET TRANSACTION [NOT] DEFERRABLE must be called before any query";
                        return fail(ACTIVE, e);
                    }
                    self.modes.deferrable = deferrable;
                }
            }
        }
        Ok(())
    }

    /// Ends the transaction, its settings kept or undone.
    fn leave(&mut self, gucs: &mut Gucs, kept: bool) {
        self.state = State::Idle;
        self.txn = None;
        self.catalog = TxnCatalog::default();
        self.savepoints.clear();
        self.undone.clear();
        match self.before.take() {
            Some(saved) if !kept => gucs.restore(saved),
            _ => gucs.commit(),
        }
    }

    /// Commits, or rolls back if a statement failed; true if it committed.
    pub(crate) async fn finish(&mut self, gucs: &mut Gucs) -> Result<bool> {
        if self.state == State::Failed {
            self.roll_back(gucs);
            return Ok(false);
        }
        let Some(txn) = self.txn.take() else {
            self.leave(gucs, true);
            return Ok(true);
        };
        let r = txn.commit().await;
        let kept = r == Ok(Ended::Committed);
        self.leave(gucs, kept);
        Ok(r? == Ended::Committed)
    }

    fn roll_back(&mut self, gucs: &mut Gucs) {
        if let Some(t) = &self.txn {
            t.rollback();
        }
        self.leave(gucs, false);
    }

    /// `COMMIT` or `ROLLBACK`; true if it committed, and what to warn of.
    pub(crate) async fn end(
        &mut self,
        commit: bool,
        chain: bool,
        gucs: &mut Gucs,
        now: impl FnOnce() -> i64,
    ) -> Result<(bool, Option<PgError>)> {
        let in_block = matches!(self.state, State::Block | State::Failed);
        if !in_block {
            if chain {
                let what = if commit { "COMMIT" } else { "ROLLBACK" };
                return fail(
                    b"25P01",
                    format!("{what} AND CHAIN can only be used in transaction blocks"),
                );
            }
            // What ran before it in the same message or batch ends all the same.
            if commit {
                self.finish(gucs).await?;
            } else {
                self.roll_back(gucs);
            }
            return Ok((commit, Some(no_transaction())));
        }
        let modes = self.modes;
        let committed = if commit {
            self.finish(gucs).await?
        } else {
            self.roll_back(gucs);
            false
        };
        if chain {
            self.start(State::Block, modes, gucs, now());
        }
        Ok((committed, None))
    }

    /// `SAVEPOINT` and its companions need a block.
    fn in_block(&self, what: &str) -> Result<()> {
        if matches!(self.state, State::Block | State::Failed) {
            return Ok(());
        }
        let e = format!("{what} can only be used in transaction blocks");
        fail(b"25P01", e)
    }

    pub(crate) fn savepoint(&mut self, name: String, gucs: &Gucs, held: Reservation) -> Result<()> {
        self.in_block("SAVEPOINT")?;
        let handle = self.txn.as_ref().map(|t| t.savepoint()).transpose()?;
        self.savepoints.push(Savepoint {
            name,
            handle,
            gucs: gucs.save(),
            modes: self.modes,
            mark: self.clock,
            _held: held,
        });
        Ok(())
    }

    /// The settings kept last, by a savepoint or the block.
    pub(crate) fn saved(&self) -> Option<&Saved> {
        let last = self.savepoints.last().map(|s| &s.gucs);
        last.or(self.before.as_ref())
    }

    fn find(&self, name: &str) -> Result<usize> {
        match self.savepoints.iter().rposition(|s| s.name == name) {
            Some(i) => Ok(i),
            None => fail(b"3B001", format!("savepoint \"{name}\" does not exist")),
        }
    }

    pub(crate) fn release(&mut self, name: &str) -> Result<()> {
        self.in_block("RELEASE SAVEPOINT")?;
        let i = self.find(name)?;
        if let (Some(t), Some(h)) = (&self.txn, self.savepoints[i].handle) {
            t.release(h)?;
        }
        // `CommitSubTransaction` puts back the mode from before it.
        self.modes.read_only = self.savepoints[i].modes.read_only;
        self.savepoints.truncate(i);
        Ok(())
    }

    pub(crate) fn rollback_to(&mut self, name: &str, gucs: &mut Gucs) -> Result<()> {
        self.in_block("ROLLBACK TO SAVEPOINT")?;
        let i = self.find(name)?;
        if let (Some(t), Some(h)) = (&self.txn, self.savepoints[i].handle) {
            t.rollback_to(h)?;
        }
        self.savepoints.truncate(i + 1);
        let s = &self.savepoints[i];
        gucs.restore(s.gucs.clone());
        self.modes = s.modes;
        // What was undone in it already is part of this, so a range is kept per point gone back to.
        self.undone.retain(|(a, _)| *a <= s.mark);
        if s.mark < self.clock {
            match self.undone.last_mut() {
                // Side by side, two are one: a loop of savepoints adds none.
                Some((_, end)) if *end == s.mark => *end = self.clock,
                _ => self.undone.push((s.mark + 1, self.clock)),
            }
        }
        if self.catalog.is_private() {
            self.catalog.changed();
        }
        self.state = State::Block;
        Ok(())
    }

    /// `AbortCurrentTransaction`: the client was sent an error.
    pub(crate) fn error(&mut self, gucs: &mut Gucs) {
        match self.state {
            State::Idle => {}
            State::Single | State::Implicit => self.roll_back(gucs),
            State::Failed => {}
            State::Block => {
                self.state = State::Failed;
                let from = self.savepoints.last().map_or(self.first, |s| s.mark + 1);
                self.lost = (from, self.clock);
                if let Some(t) = &self.txn {
                    // A store that serves no more fails every later use of it too.
                    let _ = t.fail_statement();
                }
                // The settings go back at once: the client is told of them.
                if let Some(saved) = self.saved() {
                    gucs.restore(saved.clone());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
