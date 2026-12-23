//! How an operation waits for another transaction.

use std::pin::pin;

use pscale_txn::{Engine, Step, TxnError, TxnId};
use tokio::time::sleep;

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
    /// Retries `op` until it is done, waiting between tries for whoever blocks it.
    pub(crate) async fn wait<T>(
        &self,
        waits: Waits,
        mut op: impl FnMut(&mut Engine, TxnId) -> Result<Step<T>, TxnError>,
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
            loop {
                self.waiter.woken().await;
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
        tokio::select! {
            r = waiting => r,
            () = sleep(limit) => {
                self.fail_statement()?;
                Err(StoreError::LockTimeout)
            }
        }
    }
}
