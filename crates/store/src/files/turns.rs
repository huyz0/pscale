//! Which bucket's files are worked on next, by whom, and who has to wait for that work.

use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use pscale_fold::{FoldError, Round, Tenure};
use pscale_txn::{Engine, TxnId};

use super::{BucketHost, Pace, RETRY, RETRY_MAX};
use crate::StoreError;
use crate::store::Store;

/// The longest that a commit waits for merges that are late.
const LONGEST: Duration = Duration::from_secs(1);

/// The right to work on one bucket's files, one worker's at a time, until dropped.
pub(crate) struct Turn<'a> {
    store: &'a Store,
    pub(crate) bucket: u64,
    tenure: Tenure,
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.store.files().pace(self.bucket, |p| p.busy = false);
    }
}

impl Store {
    /// Does what the buckets' files need now: folds memory that is due, compacts, tells the
    /// group, deletes what is no longer named. The runtime calls it again and again beside
    /// [`Store::tick`], a second or so after it returned; with nothing to do it makes no request.
    /// Building a file is work for a core: it wants a thread that no session waits for.
    ///
    /// Several may call it at once: each bucket is worked on by one of them, and the one whose memory
    /// holds the most comes first.
    ///
    /// An error is for the runtime's log: the store goes on, and the bucket is tried again
    /// later, each time it fails twice as much later.
    pub async fn maintain(&self) -> Result<(), FoldError> {
        let mut result = Ok(());
        // Those with a lot to do for their indexes take turns with all others.
        loop {
            let (more, done) = self.round().await;
            result = result.and(done);
            // An error is to be heard of now, not once all is done.
            if !more || result.is_err() {
                return result;
            }
        }
    }

    /// Nobody calls [`Store::maintain`] any more: what is open for the buckets' indexes is closed. An index that
    /// is being built keeps a snapshot, and with it this store, however many others let go of it.
    pub fn rest(&self) {
        let all = self.files().list.values();
        all.filter_map(|of| of.indexes()).for_each(|i| i.rest());
    }

    /// One turn for every bucket that is due, and whether one has more to do at once.
    async fn round(&self) -> (bool, Result<(), FoldError>) {
        let (mut more, mut result) = (false, Ok(()));
        let mut had = BTreeSet::new();
        while let Some(turn) = self.next_turn(&mut had) {
            let files = self.files().of(turn.bucket);
            let host = BucketHost {
                store: self,
                bucket: turn.bucket,
            };
            let done = files.maintain(&turn.tenure, &host).await;
            more |= done.as_ref().is_ok_and(|r| r.more);
            self.had_turn(&turn, &done);
            result = result.and(done.map(|_| ()));
        }
        (more, result)
    }

    /// The bucket to work on now, of those that have not `had` a turn, if one has work: first the one
    /// whose fold frees the most memory, then the one with the most new files.
    pub(crate) fn next_turn(&self, had: &mut BTreeSet<u64>) -> Option<Turn<'_>> {
        let files = self.files();
        let now = self.all.clock.now();
        let mut due = Vec::new();
        for (&bucket, of) in &files.list {
            if had.contains(&bucket) || files.pace(bucket, |p| p.busy) {
                continue;
            }
            match self.work_on(bucket) {
                Some((tenure, frees)) => {
                    let first = Reverse((frees, of.new_files()));
                    due.push((first, bucket, tenure));
                }
                None => {
                    // Work that comes meanwhile is for the next round.
                    had.insert(bucket);
                    if let Some(indexes) = of.indexes()
                        && !self.leads()
                    {
                        indexes.rest();
                    }
                }
            }
        }
        due.sort_by_key(|(first, bucket, _)| (*first, *bucket));
        let mut free = due.into_iter().filter(|&(_, bucket, _)| {
            // Another may have taken it since, and failed.
            files.pace(bucket, |p| {
                let free = !p.busy && now >= p.not_before;
                p.busy |= free;
                free
            })
        });
        let (_, bucket, tenure) = free.next()?;
        had.insert(bucket);
        Some(Turn {
            store: self,
            bucket,
            tenure,
        })
    }

    /// Notes how a turn ended: when the bucket is to have the next one, and whether it is behind.
    pub(super) fn had_turn(&self, turn: &Turn<'_>, done: &Result<Round, FoldError>) {
        let files = self.files();
        let now = self.all.clock.now();
        files.pace(turn.bucket, |p| match done {
            Ok(round) => {
                *p = Pace {
                    again: round.next,
                    fence: p.fence,
                    busy: true,
                    late: p.late,
                    ..Pace::default()
                };
                if round.more {
                    p.again = Some(pscale_clock::Timestamp::ZERO);
                }
            }
            Err(_) => {
                let wait = RETRY.saturating_mul(1 << p.failures.min(6)).min(RETRY_MAX);
                p.failures += 1;
                p.not_before = now + wait;
            }
        });
        let late = files.of(turn.bucket).new_files() >= files.files_max;
        let was = files.pace(turn.bucket, |p| std::mem::replace(&mut p.late, late));
        match (was, late) {
            (false, true) => files.late.fetch_add(1, Relaxed),
            (true, false) => files.late.fetch_sub(1, Relaxed),
            _ => 0,
        };
    }

    /// Whether merges of a bucket are late, so that commits to it wait or are refused.
    pub fn merges_are_late(&self) -> bool {
        let files = self.files();
        files.late.load(Relaxed) > 0 && files.list.keys().any(|&bucket| self.is_late(bucket))
    }

    /// Whether `bucket`'s merges are late under this node's leadership. What was so under an earlier one says
    /// nothing of now.
    fn is_late(&self, bucket: u64) -> bool {
        let g = self.lock();
        let now = g.groups[self.at].replica.tenure().map(Tenure::fence);
        now.is_some() && self.files().pace(bucket, |p| p.late && p.fence == now)
    }

    /// How long the commit of `id` waits first, since a bucket it writes to has as many new files as reads
    /// may have to look in, and merging did not help: longer with each file. Past half more it is refused.
    pub(crate) fn slowed(&self, id: TxnId) -> Result<Option<Duration>, StoreError> {
        let files = self.files();
        if files.late.load(Relaxed) == 0 {
            return Ok(None);
        }
        let Some(bucket) = self.with(|e: &mut Engine| e.bucket_written(id))? else {
            return Ok(None);
        };
        if !self.is_late(bucket) {
            return Ok(None);
        }
        let (new, most) = (files.of(bucket).new_files(), files.files_max);
        if new >= most + most / 2 {
            return Err(StoreError::Behind);
        }
        let over = (new + 1).saturating_sub(most) as u32;
        Ok(Some((LONGEST / 10 * over).min(LONGEST)))
    }
}
