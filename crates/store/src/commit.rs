//! `COMMIT` of the part of a transaction that a store has: all of it, or the one that decides.

use std::pin::Pin;
use std::sync::atomic::Ordering;
use std::time::Duration;

use pscale_txn::TxnError;
use tokio::time::{Sleep, sleep, timeout};

use crate::carry::Others;
use crate::store::Committing;
use crate::txn::Txn;
use crate::wait::Waits;
use crate::{Ended, StoreError};

/// How long a commit that is not to make others wait waits for the outcome of another's.
const PROMPT: Duration = Duration::from_millis(100);

impl Txn {
    /// `COMMIT` here, with the parts of other groups if there are any. The engine ends the
    /// transaction, whatever the answer.
    ///
    /// Two may change the catalog's version row at once; the later commit waits for the outcome of the
    /// earlier, if that is not known yet. Another may be in doubt by the time that one is not, so whether
    /// to wait is asked in the same hold of the lock that commits.
    pub(crate) async fn commit_here(
        &self,
        mut others: Option<Others>,
    ) -> Result<Ended, StoreError> {
        if !self.is_open() {
            return Err(StoreError::Txn(TxnError::NoSuchTxn));
        }
        let prompt = self.limits().prompt;
        let slowed = || self.store.slowed(self.id());
        match self.store.once_it_serves(slowed).await {
            Ok(None) => {}
            Ok(Some(_)) if prompt => {}
            Ok(Some(wait)) => sleep(wait).await,
            Err(e) => {
                self.rollback();
                return Err(e);
            }
        }
        let mut patience = None;
        let first = loop {
            let r = self.store.commit(self.id(), &self.waiter, &mut others);
            if matches!(r, Err(StoreError::NotServing)) {
                if self.store.resumes().await {
                    continue;
                }
                // Nothing reached the log.
                self.rollback();
                return Err(TxnError::NoSuchTxn.into());
            }
            if let Some(first) = r.transpose() {
                break first;
            }
            let doubt = self.wait_out_doubt(others.is_some(), &mut patience);
            match prompt {
                true => match timeout(PROMPT, doubt).await {
                    Ok(r) => r?,
                    Err(_) => {
                        self.rollback();
                        return Err(StoreError::LockTimeout);
                    }
                },
                false => doubt.await?,
            }
        };
        self.closes();
        let mut now = first?;
        loop {
            match now {
                Committing::Done(r) => {
                    self.forgotten.store(true, Ordering::Relaxed);
                    self.kept.over(false);
                    return r;
                }
                Committing::Wait => self.waiter.woken().await,
            }
            now = self.store.outcome(&self.waiter);
        }
    }

    /// Waits for those whose outcome matters to the commit: at SERIALIZABLE for `participant_timeout`
    /// in all, from when `patience` begins, since the group that knows it may have no leader.
    async fn wait_out_doubt(
        &self,
        part: bool,
        patience: &mut Option<Pin<Box<Sleep>>>,
    ) -> Result<(), StoreError> {
        let waiting = self.wait(Waits::Commit, |e, id| Ok(e.wait_out_doubt(id, part)));
        if !self.tracked {
            return waiting.await;
        }
        let limit = self.alone(|e, _| Ok(e.participant_timeout()))?;
        let over = patience.get_or_insert_with(|| Box::pin(sleep(limit)));
        tokio::select! {
            biased;
            r = waiting => r,
            () = over => {
                self.rollback();
                Err(TxnError::SerializationFailure.into())
            }
        }
    }
}
