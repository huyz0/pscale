//! How an operation waits for another transaction.

use std::pin::{Pin, pin};

use pscale_txn::{Engine, LockMode, Step, TxnError, TxnId};
use tokio::time::{Sleep, sleep};

use crate::StoreError;
use crate::txn::Txn;

/// What an operation may wait for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Waits {
    /// A commit whose record is on its way to the disk.
    Commit,
    /// A lock, under [`Limits`](crate::Limits).
    Lock,
}

/// Takes the transaction out of the queue it waits in, when dropped.
struct Leave<'a>(&'a Txn);

impl Drop for Leave<'_> {
    fn drop(&mut self) {
        self.0.store.release(|e| e.cancel_wait(self.0.id()));
    }
}

impl Txn {
    /// Retries `op` until it is done, waiting between tries for whoever blocks it, and for a leader that does
    /// not serve for the moment.
    pub(crate) async fn wait<T>(
        &self,
        waits: Waits,
        mut op: impl FnMut(&mut Engine, TxnId) -> Result<Step<T>, TxnError>,
    ) -> Result<T, StoreError> {
        let mut until = None;
        loop {
            match self.wait_once(waits, &mut op, &mut until).await {
                Err(StoreError::NotServing) if self.store.resumes().await => {}
                r => return r,
            }
        }
    }

    /// `until` is when `lock_timeout` ends, from the first wait on.
    async fn wait_once<T>(
        &self,
        waits: Waits,
        mut op: impl FnMut(&mut Engine, TxnId) -> Result<Step<T>, TxnError>,
        until: &mut Option<Pin<Box<Sleep>>>,
    ) -> Result<T, StoreError> {
        let mut attempt = || match self.now(&mut op) {
            Ok(step) => Ok(step.done()),
            Err(_) if self.waiter.is_victim() => Err(TxnError::Deadlock.into()),
            Err(e) => Err(e),
        };
        if let Some(v) = attempt()? {
            return Ok(v);
        }
        if waits == Waits::Commit {
            return self.waiter.until(attempt).await;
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
                        self.store.check_deadlock(self.id())?;
                        checked = true;
                        continue;
                    }
                    () = self.waiter.woken() => {}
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
        let until = until.get_or_insert_with(|| Box::pin(sleep(limit)));
        tokio::select! {
            r = waiting => r,
            () = until => {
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
}
