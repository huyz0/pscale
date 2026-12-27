//! A leader that does not serve for the moment: one that was busy for longer than its read lease has it back with
//! the next answers of its followers, and the transactions that it had go on.

use std::pin::Pin;

use pscale_txn::{Engine, TxnError, TxnId, View};

use crate::StoreError;
use crate::store::Store;
use crate::txn::Txn;

impl Store {
    /// After [`StoreError::NotServing`]: waits while this node leads the group and does not serve it, and says whether
    /// to ask again.
    /// Rare, so the futures that may wait for it hold no more than a box.
    pub(crate) fn resumes(&self) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        Box::pin(async {
            let mut patience = self.patience();
            while !self.serves() {
                let Some(p) = &mut patience else { return false };
                if !self.leads() || self.is_done() || !p.lasts().await {
                    return false;
                }
            }
            true
        })
    }

    /// Whether it stopped, or serves in a later term than this is for: nothing of it goes on.
    fn is_done(&self) -> bool {
        let g = self.lock();
        let serving = g.groups[self.at].serving;
        g.stopped || self.term.is_some() && serving.is_some() && serving != self.term
    }

    /// Asks `f` until it is not [`StoreError::NotServing`], or no use to wait for.
    pub(crate) async fn once_it_serves<R>(
        &self,
        mut f: impl FnMut() -> Result<R, StoreError>,
    ) -> Result<R, StoreError> {
        loop {
            match f() {
                Err(StoreError::NotServing) if self.resumes().await => {}
                r => return r,
            }
        }
    }

    /// [`Store::with`] for what a transaction does to itself alone ([`pscale_txn::Replica::alone`]).
    pub(crate) fn alone<R>(&self, f: impl FnOnce(&mut Engine) -> R) -> Result<R, StoreError> {
        let mut s = self.lock();
        if s.stopped {
            return Err(StoreError::Stopped);
        }
        self.keep_time(&mut s);
        let g = &mut s.groups[self.at];
        self.all.clock.tell(&mut g.replica);
        let r = f(g.replica.alone().ok_or(StoreError::NotServing)?);
        g.wake();
        Ok(r)
    }
}

impl Txn {
    /// [`Txn::view`], once the leader serves if it does not for the moment.
    pub async fn look(&self) -> Result<View, StoreError> {
        self.store.once_it_serves(|| self.view()).await
    }

    /// One on nothing but itself, which a leader does that does not serve for the moment.
    pub(crate) fn alone<R>(
        &self,
        f: impl FnOnce(&mut Engine, TxnId) -> Result<R, TxnError>,
    ) -> Result<R, StoreError> {
        Ok(self.store.alone(|e| f(e, self.id()))??)
    }
}
