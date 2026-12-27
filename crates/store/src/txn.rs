//! One session's open transaction.

use std::ops::Bound;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use pscale_clock::Timestamp;
use pscale_txn::{Current, Engine, Insert, Known, LockMode, Memory, Step, TxnError, TxnId, View};
use tokio::runtime::{Handle, RuntimeFlavor};

use crate::chunk::fill;
use crate::kept::Keeps;
use crate::merge::is_known;
use crate::part::{Across, Tell};
use crate::pin::Pin;
use crate::store::Store;
use crate::wait::Waits;
use crate::waiter::Waiter;
use crate::{Chunk, StoreError};

/// How long a transaction waits for a lock. They stand in for
/// [`BeginOptions::deadlock_timeout`](pscale_txn::BeginOptions), which the store does not read.
/// Neither applies to a read that waits for a commit on its way to the disk: Postgres's reads
/// take no lock, and that wait ends with the flush.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
/// A read that a file failed leaves the transaction as it was, too: a part of a scan may read what
/// nobody comes to ask for. The caller that has a use for it fails the statement.
///
/// Keys begin with their database's 8-byte id; a write of a shorter one panics.
pub struct Txn {
    pub(crate) store: Store,
    id: TxnId,
    pub(crate) waiter: Arc<Waiter>,
    limits: Mutex<Limits>,
    /// Its reads are noted, so each needs the store alone.
    pub(crate) tracked: bool,
    open: AtomicBool,
    /// Its parts in other groups, if its database is spread.
    pub(crate) across: Option<Arc<Across>>,
    /// The store has nothing of it left.
    pub(crate) forgotten: AtomicBool,
    pub(crate) kept: Keeps,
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
        waiter: Arc<Waiter>,
        limits: Limits,
        tracked: bool,
    ) -> Self {
        Self {
            store,
            id,
            waiter,
            limits: Mutex::new(limits),
            tracked,
            across: None,
            open: AtomicBool::new(true),
            forgotten: AtomicBool::new(false),
            kept: Keeps::default(),
        }
    }

    /// Its id on this leader.
    pub fn id(&self) -> TxnId {
        self.id
    }

    /// [`Store::shared`] for this transaction, `None` at once if its reads are noted.
    pub(crate) fn beside<R>(&self, f: impl FnOnce(&Engine, TxnId) -> Option<R>) -> Option<R> {
        if self.tracked {
            return None;
        }
        self.store.shared(|e| f(e, self.id))
    }

    /// Changes how long its waits last.
    pub fn set_limits(&self, limits: Limits) {
        *self.limits.lock().unwrap_or_else(PoisonError::into_inner) = limits;
        self.tell(Tell::Limits(limits));
    }

    /// Something for the parts in other groups.
    fn tell(&self, what: Tell) {
        if let Some(a) = &self.across {
            a.tell(what);
        }
    }

    pub(crate) fn limits(&self) -> Limits {
        *self.limits.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts a statement: at READ COMMITTED the next [`Txn::view`] is a fresh snapshot.
    pub fn statement(&self) -> Result<(), StoreError> {
        self.alone(|e, id| e.statement(id))
    }

    /// What the statement sees.
    pub fn view(&self) -> Result<View, StoreError> {
        Ok(self.numbered(self.now(Engine::view)?))
    }

    /// `view` with its number, for the parts in other groups.
    pub(crate) fn numbered(&self, mut view: View) -> View {
        if let Some(a) = &self.across {
            a.saw(&mut view);
        }
        view
    }

    /// Keeps `view` readable after its statement, until dropped. A `ROLLBACK TO` a savepoint
    /// older than the view ends its use: later writes would take the place of those undone.
    pub fn pin(&self, view: View) -> Result<Pin, StoreError> {
        self.store.alone(|e| e.pin(view))?;
        Ok(Pin::new(self.store.clone(), view, self.across.clone()))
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
            if let Step::Wait(n) = e.wait_for_newest(id, key)? {
                return Ok(Step::Wait(n));
            }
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
        self.alone(|e, id| Ok(e.read_latest(id)?.own(key)))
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
            let mut gone = Vec::new();
            let all = self.beside(|e, id| {
                let waiting = || self.store.is_asked();
                fill(chunk, start, waiting, |from, visit| {
                    e.shared_scan(id, view, from, end, visit, &mut gone)
                        .map(Step::Done)
                        .ok_or(())
                })
                .ok()
            });
            self.note_gone(view, gone);
            if matches!(all, Some(Step::Done(Memory::Has(())))) {
                return Ok(());
            }
            if all.is_none() {
                let all = self.ask(Waits::Commit, |e, id| {
                    fill(
                        chunk,
                        start,
                        || false,
                        |from, visit| e.scan_at(id, view, from, end, visit),
                    )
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
                fill(
                    chunk,
                    start,
                    || false,
                    |from, visit| e.scan_latest(id, from, end, visit),
                )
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

    /// The commit timestamp of the newest version of `key`, once everybody sees it.
    pub async fn newest_version(&self, key: &[u8]) -> Result<Timestamp, StoreError> {
        let newest = self.ask(Waits::Commit, |e, id| {
            Ok(match e.wait_for_newest(id, key)? {
                Step::Wait(n) => Step::Wait(n),
                Step::Done(()) => Step::Done(e.newest_version(key)),
            })
        });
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

    /// The same for one that holds nothing for which others wait: those who come later pass it, since it
    /// may wait for one of them elsewhere, until it has waited `deadlock_timeout`. Then it waits in its turn,
    /// for with writers that overlap for ever it would never have the lock.
    pub async fn lock_object_aside(&self, key: &[u8], mode: LockMode) -> Result<(), StoreError> {
        let aside = self.wait(Waits::Lock, |e, id| e.lock_object_as((id, true), key, mode));
        tokio::select! {
            biased;
            r = aside => return r,
            () = tokio::time::sleep(self.limits().deadlock) => {}
        }
        let in_turn = self.lock_object(key, mode);
        let limits = self.limits();
        let Some(limit) = limits.lock else {
            return in_turn.await;
        };
        // Both are one wait to who set `lock_timeout`.
        tokio::select! {
            r = in_turn => r,
            () = tokio::time::sleep(limit.saturating_sub(limits.deadlock)) => {
                self.fail_statement()?;
                Err(StoreError::LockTimeout)
            }
        }
    }

    /// Locks an object if nobody has to be waited for ([`Engine::try_lock_object`]).
    pub async fn try_lock_object(&self, key: &[u8], mode: LockMode) -> Result<bool, StoreError> {
        let lock = || self.now(|e, id| e.try_lock_object(id, key, mode));
        self.store.once_it_serves(lock).await
    }

    /// [`Txn::lock_object`], and the commit timestamp of the newest version of `key` under the lock.
    pub async fn lock_newest(&self, key: &[u8], mode: LockMode) -> Result<Timestamp, StoreError> {
        self.lock_object(key, mode).await?;
        self.newest_version(key).await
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
        self.alone(|e, id| e.write_derived(id, key, value))
    }

    /// Notes that it drops an index ([`Engine::drop_index`]).
    pub fn drop_index(&self, index: &[u8], rows: &[u8]) -> Result<(), StoreError> {
        self.alone(|e, id| e.drop_index(id, index, rows))
    }

    /// Notes that it takes away all rows whose keys begin with `prefix` ([`Engine::empty`]).
    pub fn empty(&self, prefix: &[u8]) -> Result<(), StoreError> {
        self.alone(|e, id| e.empty(id, prefix))
    }

    /// Records that a row it updated has a new key ([`Engine::note_move`]).
    pub fn note_move(&self, old: &[u8], new: &[u8]) -> Result<(), StoreError> {
        self.alone(|e, id| e.note_move(id, old, new))
    }

    /// `SAVEPOINT`: returns its handle.
    pub fn savepoint(&self) -> Result<u32, StoreError> {
        let s = self.alone(Engine::savepoint)?;
        self.tell(Tell::Savepoint(s));
        Ok(s)
    }

    /// `ROLLBACK TO SAVEPOINT`.
    pub fn rollback_to(&self, savepoint: u32) -> Result<(), StoreError> {
        self.alone(|e, id| e.rollback_to(id, savepoint))?;
        self.tell(Tell::RollbackTo(savepoint));
        Ok(())
    }

    /// `RELEASE SAVEPOINT`.
    pub fn release(&self, savepoint: u32) -> Result<(), StoreError> {
        self.alone(|e, id| e.release(id, savepoint))?;
        self.tell(Tell::Release(savepoint));
        Ok(())
    }

    /// Fails the transaction as an error in a statement does ([`Engine::fail_statement`]).
    pub fn fail_statement(&self) -> Result<(), StoreError> {
        self.tell(Tell::Fail);
        self.store.alone(|e| e.fail_statement(self.id))
    }

    /// `COMMIT`: once this returns, the transaction's writes survive a crash. A failed
    /// transaction rolls back instead, and says so. Whatever is asked of it afterwards fails.
    pub async fn commit(&self) -> Result<Ended, StoreError> {
        if let Some(a) = &self.across {
            let ended = self.commit_parts(a).await;
            a.end();
            if let Some(r) = ended {
                self.rollback();
                return r;
            }
        }
        self.commit_here(None).await
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open.load(Ordering::Relaxed)
    }

    /// Takes what is left to end; false if that was done before.
    pub(crate) fn closes(&self) -> bool {
        self.open.swap(false, Ordering::Relaxed)
    }

    /// `ROLLBACK`. Whatever is asked of it afterwards fails.
    pub fn rollback(&self) {
        if let Some(a) = &self.across {
            a.end();
        }
        if self.closes() {
            self.store.end(self.id, true);
            self.forgotten.store(true, Ordering::Relaxed);
            self.kept.over(true);
        }
    }

    /// One operation that cannot wait.
    pub(crate) fn now<R>(
        &self,
        f: impl FnOnce(&mut Engine, TxnId) -> Result<R, TxnError>,
    ) -> Result<R, StoreError> {
        Ok(self.store.with(|e| f(e, self.id))??)
    }
}

/// Checked before the engine is touched: a panic there would stop the store for everyone.
pub(crate) fn check_key(key: &[u8]) {
    assert!(key.len() >= 8, "a key begins with its database's 8-byte id");
}

impl Drop for Txn {
    fn drop(&mut self) {
        if !*self.forgotten.get_mut() {
            let open = *self.open.get_mut();
            self.store.end(self.id, open);
            self.kept.over(open);
        }
    }
}
