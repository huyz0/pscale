//! Merges and builds of search indexes, between folds.

use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use bytes::Bytes;
use futures_util::FutureExt;
use pscale_bucket::Manifest;
use pscale_bucket::manifest::{MAX_PACKS, MAX_RETIRED, MAX_SET};
use pscale_clock::Timestamp;
use pscale_sst::zone::ZoneExtractor;

use super::{Failed, Folder};
use crate::error::FoldError;
use crate::indexes::{Change, Done, Indexes, Job, Rows, Turn};
use crate::ledger::Claim;
use crate::objects::{Named, put_object};
use crate::record::{MAX_OUTPUTS, pack_id};

/// Applies `change` to the set in `m`, if a manifest has room for what comes of it and the packs it
/// names then are there: named before, or `put` for it. Whether the set is another now.
pub(super) fn apply(m: &mut Manifest, change: &dyn Change, put: &BTreeSet<u128>) -> bool {
    let now = m.search.as_ref();
    let index = m.freeze_index;
    let Ok(Some(set)) = catch_unwind(AssertUnwindSafe(|| change.apply(now, index))) else {
        return false;
    };
    let packs: BTreeSet<u128> = set.packs.into_iter().collect();
    let had = now.map_or(&[][..], |s| &s.packs);
    let there = |id| had.binary_search(id).is_ok() || put.contains(id);
    if set.bytes.len() > MAX_SET || packs.len() > MAX_PACKS || !packs.iter().all(there) {
        return false;
    }
    let (set, packs) = (set.bytes, packs.into_iter().collect());
    if now.is_some_and(|s| s.set == set && s.packs == packs) {
        return false;
    }
    let search = m.search.get_or_insert_default();
    (search.set, search.packs) = (set, packs);
    true
}

impl<Z: ZoneExtractor + Clone> Folder<Z> {
    /// Folds bring the seals of `indexes`, and their work takes turns with them. To be called before
    /// anything is folded.
    pub fn with_indexes(mut self, indexes: Arc<dyn Indexes>) -> Self {
        self.indexes = Some(indexes);
        self
    }

    /// The work that the search indexes call for next, and how many packs it writes. None while
    /// deletes are far behind, and for a while after some failed.
    pub(crate) fn job(
        &mut self,
        oldest: Option<Timestamp>,
        now: Timestamp,
        rows: Option<&Arc<dyn Rows>>,
    ) -> Option<(Box<dyn Job>, u32)> {
        let search = self.manifest().and_then(|m| m.search.as_ref());
        // Half is room for what one job and the claims there are may add.
        if now < self.jobs_failed.until || search.is_some_and(|s| s.retired.len() > MAX_RETIRED / 2)
        {
            return None;
        }
        // Claims cover packs only once there is a set.
        let most = if search.is_some() { MAX_OUTPUTS } else { 0 };
        let indexes = self.indexes.as_ref()?;
        let turn = Turn {
            now: self.manifest(),
            fence: self.tenure.fence(),
            oldest,
            at: now,
            rows,
        };
        let asked = catch_unwind(AssertUnwindSafe(|| {
            let job = indexes.job(turn)?;
            let packs = job.packs();
            Some((job, packs))
        }));
        match asked {
            Ok(Some((job, packs))) if packs <= most => Some((job, packs)),
            Ok(None) => {
                // A try whose answer was lost can have done it.
                self.jobs_failed = Failed::default();
                None
            }
            _ => {
                self.jobs_failed.again(now);
                None
            }
        }
    }

    /// When there may be such work though nothing was committed.
    pub(crate) fn next_job(&self) -> Option<Timestamp> {
        let asked = || self.indexes.as_ref()?.next();
        let next = || catch_unwind(AssertUnwindSafe(asked)).ok().flatten();
        self.jobs_failed.next().or_else(next)
    }

    /// Runs `job`, whose record holds `base`, to write up to `packs` packs. None if it failed,
    /// panicked, or wrote under other names.
    pub(crate) async fn work(
        &mut self,
        job: Box<dyn Job>,
        packs: u32,
        base: u128,
        now: Timestamp,
    ) -> Option<Done> {
        // Failed until it is installed: it may be given up at any wait.
        self.jobs_failed.again(now);
        let term = self.tenure.fence().term;
        let names: Vec<u128> = (0..packs).map(|n| pack_id(base, term, n)).collect();
        let running = AssertUnwindSafe(async { job.run(names.clone()).await });
        let done = running.catch_unwind().await.ok()??;
        let named = done.packs.iter().all(|(id, _)| names.contains(id));
        named.then_some(done)
    }

    /// PUTs what a job wrote and has the manifest name it. Settles `claims`, its own among them. False if
    /// its change did not fit.
    pub(crate) async fn install(
        &mut self,
        done: Done,
        claims: &[Claim],
        now: Timestamp,
    ) -> Result<bool, FoldError> {
        self.know().await?;
        let mut put = BTreeSet::new();
        for (id, bytes) in done.packs {
            self.put_pack(id, bytes).await?;
            put.insert(id);
        }
        // Work without packs says nothing of whether the store takes one.
        let failed = if put.is_empty() {
            self.jobs_failed.before()
        } else {
            Failed::default()
        };
        let Some(change) = done.change else {
            self.jobs_failed = failed;
            return Ok(true);
        };
        let mut applied = false;
        self.edit(claims, now, |m| {
            applied = apply(m, &*change, &put);
            Ok(())
        })
        .await?;
        if applied {
            self.jobs_failed = failed;
        }
        Ok(applied)
    }

    async fn put_pack(&self, id: u128, bytes: Bytes) -> Result<(), FoldError> {
        let (blob, name) = (&self.storage.blob, Named::Pack(id));
        put_object(blob, &self.tenure, self.bucket, name, bytes).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::indexes::Set;
    use pscale_bucket::Search;

    struct To(Option<Set>);

    impl Change for To {
        fn apply(&self, _: Option<&Search>, _: u64) -> Option<Set> {
            self.0.clone()
        }
    }

    #[test]
    fn a_change_is_applied_if_it_fits_and_changes_something() {
        let mut m = Manifest::default();
        let mut change = |bytes: usize, packs: &[u128], put: &[u128]| {
            let set = Set {
                bytes: vec![1; bytes].into(),
                packs: packs.to_vec(),
            };
            let put = put.iter().copied().collect();
            let was = m.clone();
            let applied = apply(&mut m, &To(Some(set)), &put);
            assert_eq!(applied, m != was);
            applied
        };
        let many: Vec<u128> = (0..=MAX_PACKS as u128).rev().collect();
        assert!(!change(1, &[7], &[]), "a pack that is nowhere");
        assert!(!change(1, &many, &many));
        assert!(change(1, &many[1..], &many));
        assert!(!change(1, &many[1..], &[]), "nothing new");
        assert!(!change(1, &many, &many));
        assert!(!change(MAX_SET + 1, &[], &[]));
        assert!(change(MAX_SET, &[], &[]));
        assert!(!change(1, &[5], &[]), "no longer there");
        assert!(change(1, &[5, 5, 3], &[3, 5]));
        assert!(!apply(&mut m, &To(None), &BTreeSet::new()));
        assert_eq!(m.search.unwrap().packs, [3, 5]);
    }
}
