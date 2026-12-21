//! One session's open transaction.

use std::ops::Bound;
use std::sync::Arc;
use std::time::Duration;

use std::ops::ControlFlow;

use pscale_clock::Timestamp;
use pscale_txn::{Commit, Current, Engine, Insert, LockMode, Step, TxnError, TxnId, View};
use tokio::runtime::{Handle, RuntimeFlavor};
use tokio::sync::Notify;
use tokio::time::{sleep, timeout};

use crate::group::{Committing, Store};
use crate::{Chunk, StoreError};

/// How long a transaction waits for a lock.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// `deadlock_timeout`: a wait this long looks for a cycle.
    pub deadlock: Duration,
    /// `lock_timeout`: a wait this long fails; `None` waits for ever.
    pub lock: Option<Duration>,
}

impl Default for Limits {
    /// Postgres's: one second, and no limit.
    fn default() -> Self {
        Self {
            deadlock: Duration::from_secs(1),
            lock: None,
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
/// A future that waits may be dropped (a cancel, `statement_timeout`); the caller then ends the
/// statement with [`Txn::fail_statement`], which takes the transaction out of the queue it was in.
pub struct Txn {
    store: Store,
    id: TxnId,
    notify: Arc<Notify>,
    limits: Limits,
    open: bool,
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
    pub(crate) fn new(store: Store, id: TxnId, notify: Arc<Notify>, limits: Limits) -> Self {
        Self {
            store,
            id,
            notify,
            limits,
            open: true,
        }
    }

    /// Its id on this leader.
    pub fn id(&self) -> TxnId {
        self.id
    }

    /// Changes how long its waits last.
    pub fn set_limits(&mut self, limits: Limits) {
        self.limits = limits;
    }

    /// Starts a statement: at READ COMMITTED the next [`Txn::view`] is a fresh snapshot.
    pub fn statement(&self) -> Result<(), StoreError> {
        self.now(|e, id| e.statement(id))
    }

    /// What the statement sees.
    pub fn view(&self) -> Result<View, StoreError> {
        self.now(Engine::view)
    }

    /// Keeps `view` readable after its statement, until dropped.
    pub fn pin(&self, view: View) -> Result<Pin, StoreError> {
        self.store.with(|e| e.pin(view))?;
        Ok(Pin {
            store: self.store.clone(),
            view,
        })
    }

    /// The row under `key` as `view` sees it, given to `f`, `None` if there is none.
    pub async fn read<R>(
        &self,
        view: View,
        key: &[u8],
        mut f: impl FnMut(Option<&[u8]>) -> R,
    ) -> Result<R, StoreError> {
        self.wait(false, |e, id| {
            Ok(match e.read_at(id, view, key)? {
                Step::Done(v) => Step::Done(f(v)),
                Step::Wait(w) => Step::Wait(w),
            })
        })
        .await
    }

    /// The newest version of `key`, its own write first, given to `f`.
    pub fn read_latest<R>(
        &self,
        key: &[u8],
        f: impl FnOnce(Option<&[u8]>) -> R,
    ) -> Result<R, StoreError> {
        self.now(|e, id| Ok(f(e.read_latest(id)?.get(key))))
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
        self.wait(false, |e, id| {
            fill(chunk, start, |from, visit| {
                e.scan_at(id, view, from, end, visit)
            })
        })
        .await
    }

    /// The same over the newest committed versions and its own writes, whatever its snapshot
    /// ([`Engine::scan_latest`]).
    pub fn scan_latest(
        &self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        chunk: &mut Chunk,
    ) -> Result<(), StoreError> {
        self.now(|e, id| {
            fill(chunk, start, |from, visit| {
                e.scan_latest(id, from, end, visit).map(Step::Done)
            })
            .map(|_| ())
        })
    }

    /// The commit timestamp of the version of `key` that `view` sees ([`Engine::version_at`]).
    pub async fn version_at(&self, view: View, key: &[u8]) -> Result<Timestamp, StoreError> {
        self.wait(false, |e, id| e.version_at(id, view, key)).await
    }

    /// The commit timestamp of the newest version of `key`.
    pub fn newest_version(&self, key: &[u8]) -> Result<Timestamp, StoreError> {
        self.store.with(|e| e.newest_version(key))
    }

    /// Locks an object, waiting in arrival order ([`Engine::lock_object`]).
    pub async fn lock_object(&self, key: &[u8], mode: LockMode) -> Result<(), StoreError> {
        self.wait(false, |e, id| e.lock_object(id, key, mode)).await
    }

    /// Locks the row `view` saw under `key`, where it is now ([`Engine::lock_current`]).
    pub async fn lock_current(
        &self,
        view: View,
        key: &[u8],
        mode: LockMode,
    ) -> Result<Current, StoreError> {
        self.wait(false, |e, id| e.lock_current(id, view, key, mode))
            .await
    }

    /// Inserts a row or a unique index entry ([`Engine::insert_unique`]).
    pub async fn insert_unique(&self, key: &[u8], value: &[u8]) -> Result<Insert, StoreError> {
        self.wait(true, |e, id| e.insert_unique(id, key, value))
            .await
    }

    /// Writes a row this transaction locked; `None` deletes it ([`Engine::write_derived`]): the
    /// lock has decided the conflict.
    pub fn write(&self, key: &[u8], value: Option<&[u8]>) -> Result<(), StoreError> {
        let id = self.id;
        Ok(self
            .store
            .with_room(|e| e.write_derived(id, key, value))??)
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
    /// transaction rolls back instead, and says so.
    pub async fn commit(mut self) -> Result<Ended, StoreError> {
        // The engine ends it now, whatever the answer.
        self.open = false;
        if let Some(c) = self.store.submit(self.id)? {
            return Ok(match c {
                Commit::RolledBack => Ended::RolledBack,
                Commit::Done(_) | Commit::Pending(_) => Ended::Committed,
            });
        }
        loop {
            match self.store.outcome(self.id)? {
                Committing::Done(r) => return r.map(|()| Ended::Committed),
                Committing::Wait => self.notify.notified().await,
            }
        }
    }

    /// `ROLLBACK`.
    pub fn rollback(self) {
        drop(self);
    }

    /// One operation that cannot wait.
    fn now<R>(
        &self,
        f: impl FnOnce(&mut Engine, TxnId) -> Result<R, TxnError>,
    ) -> Result<R, StoreError> {
        Ok(self.store.with(|e| f(e, self.id))??)
    }

    /// Retries `op` until it is done, waiting between tries for whoever blocks it. `grows` says
    /// that it adds data.
    async fn wait<T>(
        &self,
        grows: bool,
        mut op: impl FnMut(&mut Engine, TxnId) -> Result<Step<T>, TxnError>,
    ) -> Result<T, StoreError> {
        let id = self.id;
        let mut attempt = || {
            let step = if grows {
                self.store.with_room(|e| op(e, id))
            } else {
                self.store.with(|e| op(e, id))
            };
            Ok::<_, StoreError>(step??.done())
        };
        if let Some(v) = attempt()? {
            return Ok(v);
        }
        let waiting = async {
            loop {
                if timeout(self.limits.deadlock, self.notify.notified())
                    .await
                    .is_err()
                {
                    self.now(Engine::check_deadlock)?;
                    // Checked once per wait, as Postgres does: a cycle that forms later is
                    // found by the waiter that closes it.
                    self.notify.notified().await;
                }
                if let Some(v) = attempt()? {
                    return Ok(v);
                }
            }
        };
        let Some(limit) = self.limits.lock else {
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

impl Drop for Txn {
    fn drop(&mut self) {
        self.store.end(self.id, self.open);
    }
}

/// A view kept readable ([`Txn::pin`]).
pub struct Pin {
    store: Store,
    view: View,
}

impl Pin {
    /// The view.
    pub fn view(&self) -> View {
        self.view
    }
}

impl Drop for Pin {
    fn drop(&mut self) {
        // A store that serves no more keeps no versions for anyone.
        let _ = self.store.with(|e| e.unpin(self.view));
    }
}

/// What a scan calls per row.
type Visit<'a> = &'a mut dyn FnMut(&[u8], &[u8]) -> ControlFlow<()>;

/// Fills `chunk` from `scan`, which starts at the bound it is given.
fn fill(
    chunk: &mut Chunk,
    start: Bound<&[u8]>,
    scan: impl FnOnce(Bound<&[u8]>, Visit<'_>) -> Result<Step<()>, TxnError>,
) -> Result<Step<()>, TxnError> {
    chunk.clear();
    // The key to go on after is read while rows are pushed.
    let after = chunk.after().map(<[u8]>::to_vec);
    let from = after.as_deref().map_or(start, Bound::Excluded);
    let mut full = false;
    let step = scan(from, &mut |k, v| {
        if chunk.push(k, v) {
            ControlFlow::Continue(())
        } else {
            full = true;
            ControlFlow::Break(())
        }
    })?;
    if step == Step::Done(()) {
        chunk.finish(full);
    }
    Ok(step)
}
