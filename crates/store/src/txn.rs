//! One session's open transaction.

use std::ops::Bound;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use pscale_clock::Timestamp;
use pscale_txn::{
    Commit, Current, Engine, Insert, Known, LockMode, Memory, Step, TxnError, TxnId, View,
};
use tokio::runtime::{Handle, RuntimeFlavor};
use tokio::sync::Notify;
use tokio::time::sleep;

use crate::chunk::fill;
use crate::group::{Committing, Store};
use crate::merge::is_known;
use crate::pin::Pin;
use crate::{Chunk, StoreError};

/// How long a transaction waits for a lock. They stand in for
/// [`BeginOptions::deadlock_timeout`](pscale_txn::BeginOptions), which the store does not read.
/// Neither applies to a read that waits for a commit on its way to the disk: Postgres's reads
/// take no lock, and that wait ends with the flush.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// `deadlock_timeout`: a wait this long looks for a cycle.
    pub deadlock: Duration,
    /// `lock_timeout`: a wait this long fails; `None` waits for ever.
    pub lock: Option<Duration>,
    /// Who begins it, for a caller that numbers its sessions: a commit of the only session at
    /// work syncs the log on its own thread, where one of several first hands the runtime's
    /// other tasks to another thread, which costs more than the sync itself.
    pub session: Option<u64>,
}

impl Default for Limits {
    /// Postgres's: one second, and no limit.
    fn default() -> Self {
        Self {
            deadlock: Duration::from_secs(1),
            lock: None,
            session: None,
        }
    }
}

/// How `COMMIT` ended a transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    /// Its writes, if any, are durable.
    Committed,
    /// It had failed, so it rolled back.
    RolledBack,
}

/// An open transaction. Dropped without [`Txn::commit`], it rolls back.
///
/// A future that waits may be dropped (a cancel, `statement_timeout`): the transaction leaves the
/// queue it was in, and the caller fails the statement with [`Txn::fail_statement`].
///
/// Keys begin with their database's 8-byte id; a write of a shorter one panics.
pub struct Txn {
    pub(crate) store: Store,
    id: TxnId,
    notify: Arc<Notify>,
    limits: Mutex<Limits>,
    /// SSI tracks its reads, so each needs the store alone.
    tracked: bool,
    open: AtomicBool,
}

/// Runs `f`, which blocks the thread (a disk write, a long scan), letting the runtime move its
/// other tasks away first where it can.
pub fn blocking<R>(f: impl FnOnce() -> R) -> R {
    match Handle::try_current().map(|h| h.runtime_flavor()) {
        Ok(RuntimeFlavor::MultiThread) => tokio::task::block_in_place(f),
        _ => f(),
    }
}

impl Txn {
    pub(crate) fn new(
        store: Store,
        id: TxnId,
        notify: Arc<Notify>,
        limits: Limits,
        tracked: bool,
    ) -> Self {
        Self {
            store,
            id,
            notify,
            limits: Mutex::new(limits),
            tracked,
            open: AtomicBool::new(true),
        }
    }

    /// Its id on this leader.
    pub fn id(&self) -> TxnId {
        self.id
    }

    /// [`Store::shared`] for this transaction, `None` at once if SSI tracks it.
    pub(crate) fn beside<R>(&self, f: impl FnOnce(&Engine, TxnId) -> Option<R>) -> Option<R> {
        if self.tracked {
            return None;
        }
        self.store.shared(|e| f(e, self.id))
    }

    /// Changes how long its waits last.
    pub fn set_limits(&self, limits: Limits) {
        *self.limits.lock().unwrap_or_else(PoisonError::into_inner) = limits;
    }

    fn limits(&self) -> Limits {
        *self.limits.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts a statement: at READ COMMITTED the next [`Txn::view`] is a fresh snapshot.
    pub fn statement(&self) -> Result<(), StoreError> {
        self.now(|e, id| e.statement(id))
    }

    /// Starts a statement, and answers what it sees.
    pub fn next_view(&self) -> Result<View, StoreError> {
        self.now(|e, id| {
            e.statement(id)?;
            e.view(id)
        })
    }

    /// What the statement sees.
    pub fn view(&self) -> Result<View, StoreError> {
        self.now(Engine::view)
    }

    /// Keeps `view` readable after its statement, until dropped. A `ROLLBACK TO` a savepoint
    /// older than the view ends its use: later writes would take the place of those undone.
    pub fn pin(&self, view: View) -> Result<Pin, StoreError> {
        self.store.with(|e| e.pin(view))?;
        Ok(Pin::new(self.store.clone(), view))
    }

    /// The row under `key` as `view` sees it, given to `f`, `None` if there is none.
    pub async fn read<R>(
        &self,
        view: View,
        key: &[u8],
        mut f: impl FnMut(Option<&[u8]>) -> R,
    ) -> Result<R, StoreError> {
        let read = |e: &Engine, id| Some(e.shared_read(id, view, key)?.map(&mut f));
        let read = match self.beside(read).filter(is_known) {
            Some(read) => read,
            None => {
                let alone = self.ask(Waits::Commit, |e, id| {
                    Ok(e.read_at(id, view, key)?.map(|m| m.map(&mut f)))
                });
                alone.await?
            }
        };
        match read {
            Memory::Has(r) => Ok(r),
            Memory::Below(base) => {
                let found = self.below(&base, key).await?;
                Ok(f(found.and_then(|f| f.value).as_deref()))
            }
        }
    }

    /// The newest version of `key`, its own write first, given to `f`.
    pub async fn read_latest<R>(
        &self,
        key: &[u8],
        mut f: impl FnMut(Option<&[u8]>) -> R,
    ) -> Result<R, StoreError> {
        let read = self.ask(Waits::Commit, |e, id| {
            Ok(Step::Done(e.read_latest(id)?.get(key).map(&mut f)))
        });
        match read.await? {
            Memory::Has(r) => Ok(r),
            Memory::Below(base) => {
                let found = self.below(&base, key).await?;
                Ok(f(found.and_then(|f| f.value).as_deref()))
            }
        }
    }

    /// Whether the transaction's own newest write of `key` is a live value.
    pub fn wrote(&self, key: &[u8]) -> Result<bool, StoreError> {
        self.now(|e, id| Ok(e.read_latest(id)?.own(key)))
    }

    /// Fills `chunk` with the next rows of `[start, end)` as `view` sees them: the first rows
    /// for a new or restarted chunk, else those after the last it held. [`Chunk::more`] says
    /// whether to call again.
    pub async fn scan(
        &self,
        view: View,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        chunk: &mut Chunk,
    ) -> Result<(), StoreError> {
        if chunk.merge.is_none() {
            let all = self.beside(|e, id| {
                fill(chunk, start, |from, visit| {
                    e.shared_scan(id, view, from, end, visit)
                        .map(Step::Done)
                        .ok_or(())
                })
                .ok()
            });
            if matches!(all, Some(Step::Done(Memory::Has(())))) {
                return Ok(());
            }
            if all.is_none() {
                let all = self.ask(Waits::Commit, |e, id| {
                    fill(chunk, start, |from, visit| {
                        e.scan_at(id, view, from, end, visit)
                    })
                });
                if all.await?.has().is_some() {
                    return Ok(());
                }
            }
        }
        chunk.clear();
        self.fill_merged(view, start, end, true, chunk).await
    }

    /// The same over the newest committed versions and its own writes, whatever its snapshot
    /// ([`Engine::scan_latest`]).
    pub async fn scan_latest(
        &self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        chunk: &mut Chunk,
    ) -> Result<(), StoreError> {
        if chunk.merge.is_none() {
            let all = self.ask(Waits::Commit, |e, id| {
                fill(chunk, start, |from, visit| {
                    e.scan_latest(id, from, end, visit).map(Step::Done)
                })
            });
            if all.await?.has().is_some() {
                return Ok(());
            }
        }
        chunk.clear();
        self.fill_merged(Engine::newest(), start, end, false, chunk)
            .await
    }

    /// The commit timestamp of the version of `key` that `view` sees ([`Engine::version_at`]).
    pub async fn version_at(&self, view: View, key: &[u8]) -> Result<Timestamp, StoreError> {
        let beside = self
            .store
            .shared(|e| e.shared_version(self.id, view, key))
            .filter(is_known);
        let seen = match beside {
            Some(seen) => seen,
            None => {
                let alone = self.ask(Waits::Commit, |e, id| e.version_at(id, view, key));
                alone.await?
            }
        };
        self.version(seen, key).await
    }

    /// The commit timestamp of the newest version of `key`.
    pub async fn newest_version(&self, key: &[u8]) -> Result<Timestamp, StoreError> {
        let newest = self.ask(Waits::Commit, |e, _| Ok(Step::Done(e.newest_version(key))));
        self.version(newest.await?, key).await
    }

    async fn version(&self, m: Memory<Timestamp>, key: &[u8]) -> Result<Timestamp, StoreError> {
        match m {
            Memory::Has(ts) => Ok(ts),
            Memory::Below(base) => {
                let found = self.below(&base, key).await?;
                Ok(found.map_or(Timestamp::ZERO, |f| f.ts))
            }
        }
    }

    /// Locks an object, waiting in arrival order ([`Engine::lock_object`]).
    pub async fn lock_object(&self, key: &[u8], mode: LockMode) -> Result<(), StoreError> {
        self.wait(Waits::Lock, |e, id| e.lock_object(id, key, mode))
            .await
    }

    /// Locks an object like [`Txn::lock_object`], then starts a statement, and answers what it sees:
    /// all that the lock was waited for is in it, unless the transaction has one snapshot.
    pub async fn lock_then_view(&self, key: &[u8], mode: LockMode) -> Result<View, StoreError> {
        self.wait(Waits::Lock, |e, id| {
            if let Step::Wait(n) = e.lock_object(id, key, mode)? {
                return Ok(Step::Wait(n));
            }
            e.statement(id)?;
            e.view(id).map(Step::Done)
        })
        .await
    }

    /// Locks the row `view` saw under `key`, where it is now ([`Engine::lock_current`]).
    pub async fn lock_current(
        &self,
        view: View,
        key: &[u8],
        mode: LockMode,
    ) -> Result<Current, StoreError> {
        self.wait(Waits::Lock, |e, id| e.lock_current(id, view, key, mode))
            .await
    }

    /// Inserts a row or a unique index entry ([`Engine::insert_unique`]).
    pub async fn insert_unique(&self, key: &[u8], value: &[u8]) -> Result<Insert, StoreError> {
        check_key(key);
        let mut known: Option<Known> = None;
        loop {
            let tried = self.ask(Waits::Lock, |e, id| {
                e.insert_unique(id, key, value, known.as_ref())
            });
            let base = match tried.await? {
                Memory::Has(i) => return Ok(i),
                Memory::Below(base) => base,
            };
            known = self.known(base, key).await?;
        }
    }

    /// Writes a row this transaction locked; `None` deletes it ([`Engine::write_derived`]): the
    /// lock has decided the conflict.
    pub fn write(&self, key: &[u8], value: Option<&[u8]>) -> Result<(), StoreError> {
        check_key(key);
        self.now(|e, id| e.write_derived(id, key, value))
    }

    /// Records that a row it updated has a new key ([`Engine::note_move`]).
    pub fn note_move(&self, old: &[u8], new: &[u8]) -> Result<(), StoreError> {
        self.now(|e, id| e.note_move(id, old, new))
    }

    /// `SAVEPOINT`: returns its handle.
    pub fn savepoint(&self) -> Result<u32, StoreError> {
        self.now(Engine::savepoint)
    }

    /// `ROLLBACK TO SAVEPOINT`.
    pub fn rollback_to(&self, savepoint: u32) -> Result<(), StoreError> {
        self.now(|e, id| e.rollback_to(id, savepoint))
    }

    /// `RELEASE SAVEPOINT`.
    pub fn release(&self, savepoint: u32) -> Result<(), StoreError> {
        self.now(|e, id| e.release(id, savepoint))
    }

    /// Fails the transaction as an error in a statement does ([`Engine::fail_statement`]).
    pub fn fail_statement(&self) -> Result<(), StoreError> {
        let id = self.id;
        self.store.with(|e| e.fail_statement(id))
    }

    /// `COMMIT`: once this returns, the transaction's writes survive a crash. A failed
    /// transaction rolls back instead, and says so. Whatever is asked of it afterwards fails.
    pub async fn commit(&self) -> Result<Ended, StoreError> {
        // The engine ends it now, whatever the answer.
        if !self.open.swap(false, Ordering::Relaxed) {
            return Err(StoreError::Txn(TxnError::NoSuchTxn));
        }
        if let Some(c) = self.store.submit(self.id)? {
            return Ok(match c {
                Commit::RolledBack => Ended::RolledBack,
                Commit::Done(_) | Commit::Pending(_) => Ended::Committed,
            });
        }
        loop {
            match self.store.outcome(self.id) {
                Committing::Done(r) => return r.map(|()| Ended::Committed),
                Committing::Wait => self.notify.notified().await,
            }
        }
    }

    /// `ROLLBACK`. Whatever is asked of it afterwards fails.
    pub fn rollback(&self) {
        if self.open.swap(false, Ordering::Relaxed) {
            self.store.end(self.id, true);
        }
    }

    /// One operation that cannot wait.
    pub(crate) fn now<R>(
        &self,
        f: impl FnOnce(&mut Engine, TxnId) -> Result<R, TxnError>,
    ) -> Result<R, StoreError> {
        Ok(self.store.with(|e| f(e, self.id))??)
    }

    /// Retries `op` until it is done, waiting between tries for whoever blocks it.
    pub(crate) async fn wait<T>(
        &self,
        waits: Waits,
        mut op: impl FnMut(&mut Engine, TxnId) -> Result<Step<T>, TxnError>,
    ) -> Result<T, StoreError> {
        let mut attempt = || Ok::<_, StoreError>(self.now(&mut op)?.done());
        if let Some(v) = attempt()? {
            return Ok(v);
        }
        if waits == Waits::Commit {
            loop {
                self.notify.notified().await;
                if let Some(v) = attempt()? {
                    return Ok(v);
                }
            }
        }
        // However the wait ends, no queue keeps an entry of it.
        let _leave = Leave(self);
        let limits = self.limits();
        let waiting = async {
            let mut check = pin!(sleep(limits.deadlock));
            let mut checked = false;
            loop {
                tokio::select! {
                    biased;
                    () = &mut check, if !checked => {
                        self.now(Engine::check_deadlock)?;
                        checked = true;
                        continue;
                    }
                    () = self.notify.notified() => {}
                }
                if let Some(v) = attempt()? {
                    return Ok(v);
                }
                // Still blocked, maybe by another holder: a new wait, with a check of its own.
                // A check still due stays due, however often others wake this one.
                if checked {
                    check.set(sleep(limits.deadlock));
                    checked = false;
                }
            }
        };
        let Some(limit) = limits.lock else {
            return waiting.await;
        };
        tokio::select! {
            r = waiting => r,
            () = sleep(limit) => {
                self.fail_statement()?;
                Err(StoreError::LockTimeout)
            }
        }
    }
}

/// What an operation may wait for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Waits {
    /// A commit whose record is on its way to the disk.
    Commit,
    /// A lock, under [`Limits`].
    Lock,
}

/// Takes the transaction out of the queue it waits in, when dropped.
struct Leave<'a>(&'a Txn);

impl Drop for Leave<'_> {
    fn drop(&mut self) {
        // A stopped store has no queues.
        let _ = self.0.store.with(|e| e.cancel_wait(self.0.id));
    }
}

/// Checked before the engine is touched: a panic there would stop the store for everyone.
pub(crate) fn check_key(key: &[u8]) {
    assert!(key.len() >= 8, "a key begins with its database's 8-byte id");
}

impl Drop for Txn {
    fn drop(&mut self) {
        self.store.end(self.id, *self.open.get_mut());
    }
}
