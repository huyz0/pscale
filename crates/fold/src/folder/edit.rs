//! Edits of the manifest, and deleting what it names no more.

use std::collections::BTreeSet;

use futures_util::future::join_all;
use pscale_blob::Priority;
use pscale_bucket::{Manifest, Retired, Written};
use pscale_clock::Timestamp;
use pscale_sst::KeyRange;
use pscale_sst::zone::ZoneExtractor;

use super::{DELETES, EDITS, Folder, SWEEP, SWEEP_AGAIN, later};
use crate::error::FoldError;
use crate::ledger::Claim;
use crate::objects::Named;

impl<Z: ZoneExtractor + Clone> Folder<Z> {
    /// Replaces the manifest by `change` applied to it, and settles `claims`: each id they cover
    /// that the new manifest does not name, and each file and pack it names no more, is listed for
    /// deletion. No request if nothing changes. A manifest another leader wrote meanwhile is
    /// taken, and `change` applied to that.
    pub(super) async fn edit(
        &mut self,
        claims: &[Claim],
        now: Timestamp,
        mut change: impl FnMut(&mut Manifest) -> Result<(), FoldError>,
    ) -> Result<(), FoldError> {
        self.know().await?;
        for _ in 0..EDITS {
            let old = self.manifest().cloned().unwrap_or_default();
            let mut next = (*old).clone();
            change(&mut next)?;
            // Neither an id still named nor one listed already.
            let mut known: BTreeSet<u128> = next.set.ssts.iter().map(|e| e.id).collect();
            known.extend(next.retired.iter().map(|r| r.id));
            let gone = old.set.ssts.iter().map(|e| e.id);
            let gone = gone.chain(claims.iter().flat_map(Claim::ids));
            let at = now.as_u64();
            let new = gone.filter(|&id| known.insert(id));
            next.retired.extend(new.map(|id| Retired { id, at }));
            if let Some(s) = &mut next.search {
                let mut known: BTreeSet<u128> = s.packs.iter().copied().collect();
                known.extend(s.retired.iter().map(|r| r.id));
                let gone = old.search.iter().flat_map(|s| s.packs.iter().copied());
                let gone = gone.chain(claims.iter().flat_map(Claim::packs));
                let new = gone.filter(|&id| known.insert(id));
                s.retired.extend(new.map(|id| Retired { id, at }));
            }
            if next == *old {
                return Ok(());
            }
            next.retired
                .retain(|r| !self.deleted.contains(&Named::Sst(r.id)));
            if let Some(s) = &mut next.search {
                s.retired
                    .retain(|r| !self.deleted.contains(&Named::Pack(r.id)));
            }
            self.tenure.check()?;
            let fence = self.tenure.fence();
            match self.manifests.write(self.base.as_ref(), next, fence).await {
                Ok(Written::Committed(l)) => {
                    self.deleted.clear();
                    self.adopt(Some(l));
                    return self.tenure.check();
                }
                Ok(Written::Lost(l) | Written::Overtaken(l)) => {
                    // Until it is adopted what the store holds is not known.
                    self.loaded = false;
                    self.known.check(Some(&l.manifest))?;
                    self.adopt(Some(l));
                }
                Err(e) => {
                    // What the store holds now is not known: read it before going on.
                    self.loaded = false;
                    return Err(e.into());
                }
            }
        }
        Err(FoldError::Contended)
    }

    /// Settles `claims`, whose folds and compactions are over: what they may have written and the
    /// manifest does not name is listed for deletion. No request if it all is already.
    pub async fn settle(&mut self, claims: &[Claim], now: Timestamp) -> Result<(), FoldError> {
        if claims.is_empty() {
            return Ok(());
        }
        self.edit(claims, now, |_| Ok(())).await
    }

    /// Hides every version in `range` older than `ts` (`DROP TABLE`, `DROP DATABASE`). No snapshot
    /// below `ts` may be open or opened again; one manifest write.
    pub async fn drop_range(
        &mut self,
        range: &KeyRange,
        ts: Timestamp,
        now: Timestamp,
    ) -> Result<(), FoldError> {
        let keys = self.storage.keys.clone();
        self.edit(&[], now, |m| {
            let at = ts.as_u64();
            if !(m.set.drops.iter()).any(|d| d.ts == at && d.range.bounds() == *range) {
                m.set.add_drop(range, at, &*keys)?;
                m.gc_horizon = m.gc_horizon.max(at);
            }
            Ok(())
        })
        .await
    }

    /// Deletes the listed objects that waited long enough and that no view held on this node
    /// names, some of them if there are very many. Each is asked for once: it leaves the list with
    /// the next manifest write. Says when to come back for the rest.
    pub async fn sweep(&mut self, now: Timestamp) -> Result<Option<Timestamp>, FoldError> {
        let Some(m) = self.manifest().cloned() else {
            return Ok(None);
        };
        let after = |r: &Retired| later(Timestamp::from_u64(r.at), self.settings.retire_after);
        let packs = m.search.iter().flat_map(|s| &s.retired);
        let all = (m.retired.iter().map(|r| (Named::Sst(r.id), r)))
            .chain(packs.map(|r| (Named::Pack(r.id), r)));
        let left = all.filter(|(name, _)| !self.deleted.contains(name));
        let (due, waiting): (Vec<_>, Vec<_>) = left.partition(|(_, r)| after(r) <= now);
        let mut next = waiting.into_iter().map(|(_, r)| after(r)).min();
        let held = self.held.ids();
        let due = due.iter().map(|(name, _)| *name);
        let (held, due): (Vec<Named>, Vec<Named>) = due.partition(|name| held.contains(name));
        if !held.is_empty() || due.len() > SWEEP {
            let again = later(now, SWEEP_AGAIN);
            next = Some(next.map_or(again, |n| n.min(again)));
        }
        for some in due[..due.len().min(SWEEP)].chunks(DELETES) {
            self.tenure.check()?;
            let (blob, bucket) = (&self.storage.blob, self.bucket);
            let delete = |&name: &Named| async move {
                let key = name.key(bucket);
                blob.delete(&key, Priority::Background).await.map(|()| name)
            };
            for done in join_all(some.iter().map(delete)).await {
                self.deleted.insert(done?);
            }
        }
        Ok(next)
    }
}
