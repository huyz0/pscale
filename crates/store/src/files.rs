//! The files behind a store's memory: loading them, and the background work on them.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use pscale_bucket::{Fence, Fold, View as Files};
use pscale_clock::Timestamp;
use pscale_fold::{FoldError, Host, Record, Shared, Tenure, Work, later};
use pscale_sim::SimTime;
use pscale_sst::zone::NoZones;
use pscale_txn::{Layout, TxnId};
use tokio::sync::Notify;

use crate::StoreError;
use crate::group::{Committing, State, Store};

/// The first wait after a failed round of a bucket's work, and the longest, doubling in between.
const RETRY: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(60);

/// Where the data of a store goes once it is folded out of memory.
#[derive(Clone)]
pub struct FileSettings {
    /// What every bucket uses.
    pub shared: Shared<NoZones>,
    /// Which bucket holds which databases.
    pub layout: Layout,
}

/// When a bucket is to be worked on though no commit calls for it.
#[derive(Clone, Copy, Debug, Default)]
struct Pace {
    /// An object is to be deleted then, or a compaction tried again.
    again: Option<Timestamp>,
    failures: u32,
    not_before: SimTime,
    /// The leadership it was set in: another knows nothing of what is left to delete.
    fence: Option<Fence>,
}

#[derive(Default)]
pub(crate) struct Buckets {
    list: BTreeMap<u64, pscale_fold::Files<NoZones>>,
    pace: Mutex<BTreeMap<u64, Pace>>,
    random: Option<Arc<dyn Fn() -> u128 + Send + Sync>>,
    retire_after: Duration,
}

impl Buckets {
    pub(crate) fn new(s: FileSettings) -> Self {
        let files = |id| (id, pscale_fold::Files::new(id, s.shared.clone()));
        Self {
            list: s.layout.buckets().map(files).collect(),
            pace: Mutex::default(),
            random: Some(s.shared.random.clone()),
            retire_after: s.shared.settings.retire_after,
        }
    }

    pub(crate) fn of(&self, bucket: u64) -> &pscale_fold::Files<NoZones> {
        &self.list[&bucket]
    }

    fn pace<R>(&self, bucket: u64, f: impl FnOnce(&mut Pace) -> R) -> R {
        let mut all = self.pace.lock().unwrap_or_else(PoisonError::into_inner);
        f(all.entry(bucket).or_default())
    }
}

impl Store {
    /// Does what the buckets' files need now: folds memory that is due, compacts, tells the
    /// group, deletes what is no longer named. The runtime calls it again and again beside
    /// [`Store::tick`], a second or so after it returned; with nothing to do it makes no request.
    /// Building a file is work for a core: it wants a thread that no session waits for.
    ///
    /// An error is for the runtime's log: the store goes on, and the bucket is tried again
    /// later, each time it fails twice as much later.
    pub async fn maintain(&self) -> Result<(), FoldError> {
        let mut result = Ok(());
        for (&bucket, files) in &self.0.files.list {
            let now = self.0.clock.now();
            if now < self.0.files.pace(bucket, |p| p.not_before) {
                continue;
            }
            let Some(tenure) = self.work_on(bucket) else {
                continue;
            };
            let host = BucketHost {
                store: self,
                bucket,
            };
            let done = files.maintain(&tenure, &host).await;
            self.0.files.pace(bucket, |p| match &done {
                Ok(again) => {
                    *p = Pace {
                        again: *again,
                        fence: p.fence,
                        ..Pace::default()
                    }
                }
                Err(_) => {
                    let wait = RETRY.saturating_mul(1 << p.failures.min(6)).min(RETRY_MAX);
                    p.failures += 1;
                    p.not_before = now + wait;
                }
            });
            result = result.and(done.map(|_| ()));
        }
        result
    }

    /// This node's leadership if `bucket` has work now.
    fn work_on(&self, bucket: u64) -> Option<Tenure> {
        let mut g = self.lock();
        if g.stopped {
            return None;
        }
        g.replica.advance(self.0.clock.now());
        let tenure = g.replica.tenure().cloned()?;
        let (now, folded) = (g.replica.now(), g.replica.folded(bucket) > 0);
        let pace = self.0.files.pace(bucket, |p| {
            if p.fence != Some(tenure.fence()) {
                // An earlier leader may have left objects to delete, if the log, which goes back
                // to the group's last folds, has one of this bucket: one look at the manifest
                // once their time has come.
                let look = later(now, self.0.files.retire_after);
                p.again = folded.then_some(look);
                p.fence = Some(tenure.fence());
            }
            *p
        });
        let due = pace.failures > 0
            || g.replica.wants_folder(bucket)
            || pace.again.is_some_and(|at| at <= now);
        due.then_some(tenure)
    }

    /// Loads the files this leader found `bucket` with, for a read that needs them.
    pub(crate) async fn load(&self, bucket: u64) -> Result<(), StoreError> {
        let (tenure, known) = {
            let g = self.lock();
            if g.stopped {
                return Err(StoreError::Stopped);
            }
            let tenure = g.replica.tenure().cloned();
            (
                tenure.ok_or(StoreError::NotServing)?,
                g.replica.known(bucket),
            )
        };
        let files = self.0.files.of(bucket).load(&tenure, &known).await;
        let files = files.map_err(|e| StoreError::from(&e))?;
        self.shown(|s| s.replica.show_first(&tenure, bucket, files));
        Ok(())
    }

    /// One change of the files shown, then frees the memory they cover without the lock.
    fn shown(&self, f: impl FnOnce(&mut State)) {
        let mut g = self.lock();
        if g.stopped {
            return;
        }
        f(&mut g);
        let gone = g.replica.take_gone();
        drop(g);
        drop(gone);
    }
}

/// One bucket of the store, as its folder sees it.
struct BucketHost<'a> {
    store: &'a Store,
    bucket: u64,
}

/// A record in the log whose outcome is awaited.
struct Waiting<'a> {
    store: &'a Store,
    id: TxnId,
    notify: Arc<Notify>,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.store.end(self.id, false);
    }
}

impl<'a> BucketHost<'a> {
    /// Submits a record, and waits until this node applied it.
    async fn append(
        &self,
        tenure: &Tenure,
        submit: impl FnOnce(&mut State) -> Option<TxnId> + Send,
    ) -> Result<(), FoldError> {
        let w = {
            let mut g = self.store.lock();
            if g.stopped {
                return Err(FoldError::Over);
            }
            g.replica.advance(self.store.0.clock.now());
            let id = submit(&mut g);
            let notify = Arc::new(Notify::new());
            if let Some(id) = id {
                g.sessions.insert(id, notify.clone());
                g.committing.push_back(id);
            }
            g.settle();
            let refused = if tenure.is_over() || g.replica.tenure().is_none() {
                FoldError::Over
            } else {
                FoldError::Log
            };
            Waiting {
                store: self.store,
                id: id.ok_or(refused)?,
                notify,
            }
        };
        loop {
            match self.store.outcome(w.id) {
                Committing::Done(Ok(())) => return Ok(()),
                Committing::Done(Err(StoreError::Txn(_))) => return Err(FoldError::Log),
                Committing::Done(Err(_)) => return Err(FoldError::Over),
                Committing::Wait => w.notify.notified().await,
            }
        }
    }
}

impl Host for BucketHost<'_> {
    fn due(&self) -> bool {
        self.store.lock().replica.fold_due(self.bucket)
    }

    fn work(&self) -> Work {
        let mut g = self.store.lock();
        g.replica.advance(self.store.0.clock.now());
        let work = g.replica.fold_work(self.bucket);
        work.expect("the layout's bucket")
    }

    fn random(&self) -> u128 {
        let random = self.store.0.files.random.as_ref();
        random.expect("a store with files")()
    }

    async fn log(&self, tenure: &Tenure, record: Record) -> Result<(), FoldError> {
        self.append(tenure, |s| {
            s.replica
                .log_record(tenure, &record, &mut s.node, &mut s.events)
        })
        .await
    }

    async fn installed(
        &self,
        tenure: &Tenure,
        freeze_index: u64,
        folds: Vec<Fold>,
        settled: u64,
    ) -> Result<(), FoldError> {
        self.append(tenure, |s| {
            s.replica.log_installed(
                tenure,
                self.bucket,
                freeze_index,
                folds,
                settled,
                &mut s.node,
                &mut s.events,
            )
        })
        .await
    }

    fn show(&self, tenure: &Tenure, files: Option<Arc<Files>>) {
        self.store
            .shown(|s| s.replica.show(tenure, self.bucket, files));
    }
}

#[cfg(test)]
mod tests;
