//! One leader's work on one bucket's files (decision OQ-58): loading the manifest, folding frozen
//! parts into L0, compacting, and deleting what no manifest names.
//!
//! A [`Folder`] lives for one [`Tenure`]: the term its node leads the group in. Its writes carry
//! that term, and it does nothing more once the tenure is over, so a job begun in an earlier term
//! cannot act in a later one. It never deletes an object a view still held on this node names.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::join_all;
use pscale_blob::Priority;
use pscale_bucket::manifest::{MAX_FOLDS, MAX_RETIRED};
use pscale_bucket::store::sst_key;
use pscale_bucket::{
    Fold, Frozen, Loaded, Manifest, ManifestError, Manifests, Retired, View, Written,
};
use pscale_clock::Timestamp;
use pscale_sst::manifest::SstEntry;
use pscale_sst::zone::ZoneExtractor;
use pscale_sst::{KeyRange, Uncached};

use crate::compact::{self, Job, Options, l0_files, plan};
use crate::error::FoldError;
use crate::flush::{Built, flush};
use crate::ledger::{Claim, Logged};
use crate::objects::{Files, Object, put};
use crate::record::{MAX_OUTPUTS, sst_id};
use crate::settings::{Settings, Storage};
use crate::tenure::{Held, Tenure};

/// How long a compaction that failed waits: this, doubled for each failure in a row, to
/// [`RETRY_MOST`].
const RETRY_LEAST: Duration = Duration::from_secs(10);
const RETRY_MOST: Duration = Duration::from_secs(3600);
/// Deletes sent at once, and in one sweep.
const DELETES: usize = 16;
const SWEEP: usize = 1_024;
/// How soon a sweep looks again at an object that was due and held.
const SWEEP_AGAIN: Duration = Duration::from_secs(60);

/// Times one edit is tried over manifests other leaders replaced meanwhile.
const EDITS: usize = 8;

/// `t` plus `d`, by the wall clock part.
pub fn later(t: Timestamp, d: Duration) -> Timestamp {
    let d = u64::try_from(d.as_micros()).unwrap_or(u64::MAX);
    let end = Timestamp::from_u64(u64::MAX).micros();
    Timestamp::from_parts(t.micros().saturating_add(d).min(end), 0)
}

/// The L0 SSTs of `m`.
fn l0(m: &Manifest) -> Vec<u128> {
    let l0 = m.set.ssts.iter().filter(|e| e.level == 0);
    l0.map(|e| e.id).collect()
}

/// A compaction worth doing, before its record is logged.
#[derive(Clone, Debug)]
pub struct Planned {
    job: Job,
    options: Options,
    /// The most SSTs it will write: what its record must say.
    pub outputs: u32,
}

/// One bucket's files, as the leader of one term works on them.
pub struct Folder<Z> {
    storage: Storage,
    manifests: Manifests,
    tenure: Tenure,
    settings: Settings,
    zones: Z,
    held: Arc<Held>,
    bucket: u64,
    /// The manifest is known: `base` is it, or there is none yet.
    loaded: bool,
    base: Option<Loaded>,
    view: Option<Arc<View>>,
    /// The fold being written: the same bytes whenever it is tried again.
    built: Option<(u64, Built)>,
    /// Deleted, still on the manifest's list.
    deleted: BTreeSet<u128>,
    /// What every manifest of another writer is held against.
    known: Logged,
    /// Compactions failed in a row, and when the next may start.
    failed: (u32, Timestamp),
    /// L0 as a compaction that made it no smaller left it: another would do the same.
    stuck: Vec<u128>,
}

impl<Z> std::fmt::Debug for Folder<Z> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Folder")
            .field("bucket", &self.bucket)
            .field("tenure", &self.tenure)
            .field("view", &self.view)
            .finish_non_exhaustive()
    }
}

impl<Z: ZoneExtractor + Clone> Folder<Z> {
    /// The work of `tenure` on the bucket `manifests` is for, before any request. Kept as long as
    /// the tenure: a second one is refused, since a fold's id is the same whenever it is tried,
    /// and only the folder that began it has the bytes.
    pub fn new(
        storage: Storage,
        manifests: Manifests,
        tenure: Tenure,
        settings: Settings,
        zones: Z,
        held: Arc<Held>,
    ) -> Result<Self, FoldError> {
        if !tenure.take(manifests.bucket()) {
            return Err(FoldError::Taken);
        }
        Ok(Self {
            bucket: manifests.bucket(),
            storage,
            manifests,
            tenure,
            settings,
            zones,
            held,
            loaded: false,
            base: None,
            view: None,
            built: None,
            deleted: BTreeSet::new(),
            known: Logged::unheard(),
            failed: (0, Timestamp::ZERO),
            stuck: Vec::new(),
        })
    }

    /// The bucket.
    pub fn bucket(&self) -> u64 {
        self.bucket
    }

    /// Whether the manifest is known.
    pub fn loaded(&self) -> bool {
        self.loaded
    }

    /// The leadership it works under.
    pub fn tenure(&self) -> &Tenure {
        &self.tenure
    }

    /// The files of the manifest it knows; none before it is loaded or while the bucket has none.
    pub fn view(&self) -> Option<&Arc<View>> {
        self.view.as_ref()
    }

    /// The manifest it knows.
    pub fn manifest(&self) -> Option<&Arc<Manifest>> {
        self.base.as_ref().map(|b| &b.manifest)
    }

    /// The newest freeze the files hold; 0 before the first fold.
    pub fn freeze_index(&self) -> u64 {
        self.manifest().map_or(0, |m| m.freeze_index)
    }

    /// Begins with a manifest read before, held against `known` already.
    pub(crate) fn start(&mut self, from: Option<Loaded>, known: Logged) {
        self.expect(known);
        self.adopt(from);
    }

    /// From now on a manifest that another wrote is held against `known`: what the log says now.
    pub fn expect(&mut self, known: Logged) {
        let folded = self.known.folded.max(known.folded);
        self.known = Logged { folded, ..known };
    }

    /// Reads the manifest: one request, unless it is known. One without the freeze `installed`,
    /// the newest an applied install record covers, is refused: it is older than what the group
    /// dropped its memory for.
    pub async fn load(&mut self, installed: u64) -> Result<Option<Arc<View>>, FoldError> {
        self.known.folded = self.known.folded.max(installed);
        self.know().await?;
        Ok(self.view.clone())
    }

    async fn know(&mut self) -> Result<(), FoldError> {
        self.tenure.check()?;
        if !self.loaded {
            let got = self.manifests.load(self.tenure.fence()).await?;
            self.tenure.check()?;
            self.known.check(got.as_ref().map(|l| &*l.manifest))?;
            self.adopt(got);
        }
        Ok(())
    }

    /// Folds in the manifest that no install record up to `installed` names; past
    /// [`MAX_FOLDS`] no other is added.
    pub fn unreported(&self, installed: u64) -> usize {
        let folds = self.manifest().map_or(&[][..], |m| &m.folds);
        folds.iter().filter(|f| f.freeze_index > installed).count()
    }

    /// Bytes of a fold built and not yet installed, held beside its frozen part.
    pub fn pending_bytes(&self) -> usize {
        self.built.as_ref().map_or(0, |(_, b)| b.object.len())
    }

    fn adopt(&mut self, base: Option<Loaded>) {
        self.view = base.as_ref().map(|b| {
            let s = &self.storage;
            let view = Arc::new(View::new(b.manifest.clone(), &s.cache, s.keys.clone()));
            self.held.add(&view);
            view
        });
        (self.base, self.loaded) = (base, true);
    }

    /// Replaces the manifest by `change` applied to it, and settles `claims`: each id they cover
    /// that the new manifest does not name, and each file it names no more, is listed for
    /// deletion. No request if nothing changes. A manifest another leader wrote meanwhile is
    /// taken, and `change` applied to that.
    async fn edit(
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
            if next == *old {
                return Ok(());
            }
            next.retired.retain(|r| !self.deleted.contains(&r.id));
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

    /// Folds `part`, the oldest frozen part the files do not hold, into one L0 file, and settles
    /// `claims`, its own freeze's among them. `installed` is the newest freeze an applied install
    /// record covers. One PUT and one manifest write; only a manifest write if another leader
    /// folded the part first.
    pub async fn fold(
        &mut self,
        part: &Frozen,
        base: u128,
        claims: &[Claim],
        installed: u64,
        now: Timestamp,
    ) -> Result<(), FoldError> {
        self.known.folded = self.known.folded.max(installed);
        self.know().await?;
        let index = part.index();
        if self.freeze_index() < index {
            if self.unreported(installed) >= MAX_FOLDS {
                return Err(ManifestError::TooLarge.into());
            }
            if self.built.as_ref().is_none_or(|(i, _)| *i != index) {
                let id = sst_id(base, self.tenure.fence().term, 0);
                let (keys, zones) = (&*self.storage.keys, self.zones.clone());
                let b = flush(part.table(), id, &self.settings.flush, zones, keys)?;
                self.built = Some((index, b));
            }
            let built = self.built.as_ref().expect("built above");
            put(&self.storage.blob, &self.tenure, self.bucket, &built.1).await?;
        }
        // Kept until it is installed: a try given up half-way is repeated with the same bytes.
        let built = self.built.clone();
        let keys = self.storage.keys.clone();
        self.edit(claims, now, |m| {
            let Some((_, b)) = built.as_ref().filter(|_| m.freeze_index < index) else {
                return Ok(());
            };
            let all = KeyRange::all();
            let e = SstEntry::new(0, m.next_l0, &all, b.meta.clone(), &*keys)?;
            m.set.ssts.push(e);
            m.next_l0 += 1;
            m.folded_through = m.folded_through.max(part.table().newest().as_u64());
            m.freeze_index = index;
            m.folds.retain(|f| f.freeze_index > installed);
            m.folds.push(Fold {
                freeze_index: index,
                id: b.meta.sst_id,
                digest: b.digest,
            });
            Ok(())
        })
        .await?;
        self.built = None;
        Ok(())
    }

    /// The compaction the files call for, for reads at or above `oldest`, the oldest snapshot
    /// open on this leader. None while deletes are far behind, since its inputs would join them,
    /// for a while after one failed, and if the last one could not make L0 smaller.
    pub fn compaction(&self, oldest: Option<Timestamp>, now: Timestamp) -> Option<Planned> {
        if now < self.failed.1 {
            return None;
        }
        self.wanted(oldest)
    }

    fn wanted(&self, oldest: Option<Timestamp>) -> Option<Planned> {
        let m = self.manifest()?;
        if m.retired.len() > MAX_RETIRED / 2 {
            return None;
        }
        if !self.stuck.is_empty() && self.stuck == l0(m) {
            return None;
        }
        let horizon = oldest.map_or(u64::MAX, Timestamp::as_u64);
        let job = plan(&m.set, &self.settings.policy, horizon.min(m.folded_through))?;
        let read: u64 = job.inputs.iter().map(|e| e.meta.object_len).sum();
        // Outputs are cut past the target only, and zstd makes no output larger than its
        // inputs' share; twice that leaves room for cuts by tombstones and by keys.
        let mut options = self.settings.compact.clone();
        let most = u64::from(MAX_OUTPUTS / 4);
        options.target_bytes = options.target_bytes.max(read.div_ceil(most)).max(1);
        options.max_bytes = options.max_bytes.max(options.target_bytes);
        let outputs = 2 * read.div_ceil(options.target_bytes) + 2;
        Some(Planned {
            job,
            options,
            outputs: outputs as u32,
        })
    }

    /// Runs `planned`, whose record holds `base`, and puts its outputs in the place of its inputs.
    /// Settles `claims`, its own record's among them. False if another leader replaced an input
    /// first: then what it wrote is listed for deletion. Only for the tenure that logged the
    /// record.
    pub async fn compact(
        &mut self,
        planned: &Planned,
        base: u128,
        claims: &[Claim],
        now: Timestamp,
    ) -> Result<bool, FoldError> {
        self.know().await?;
        let job = &planned.job;
        // Failed until it is done: it may be given up at any wait.
        let wait = RETRY_LEAST.saturating_mul(1 << self.failed.0.min(16));
        self.failed = (self.failed.0 + 1, later(now, wait.min(RETRY_MOST)));
        let before = self.manifest().map_or(0, |m| l0_files(&m.set));
        let sources: Vec<Uncached<Object>> = job
            .inputs
            .iter()
            .map(|e| {
                Uncached(Object {
                    blob: self.storage.blob.clone(),
                    key: sst_key(self.bucket, e.id),
                })
            })
            .collect();
        let mut files = Files {
            blob: &self.storage.blob,
            tenure: &self.tenure,
            bucket: self.bucket,
            base,
            next: 0,
            most: planned.outputs,
        };
        let drops = self
            .manifest()
            .map_or_else(Vec::new, |m| m.set.drops.clone());
        let done = compact::run(
            job,
            &drops,
            &sources.iter().collect::<Vec<_>>(),
            &*self.storage.keys,
            self.zones.clone(),
            &planned.options,
            &mut files,
        )
        .await;
        self.tenure.check()?;
        let done = done?;
        let mut applied = false;
        self.edit(claims, now, |m| {
            applied = match done.edit(job, &mut m.set) {
                Ok(()) => true,
                Err(pscale_sst::Error::Stale(_)) => false,
                Err(e) => return Err(e.into()),
            };
            if applied {
                m.gc_horizon = m.gc_horizon.max(job.horizon);
            }
            Ok(())
        })
        .await?;
        self.failed = (0, Timestamp::ZERO);
        let m = self.manifest().filter(|m| l0_files(&m.set) >= before);
        self.stuck = m.map_or_else(Vec::new, |m| l0(m));
        Ok(applied)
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
        let left = m.retired.iter().filter(|r| !self.deleted.contains(&r.id));
        let (due, waiting): (Vec<_>, Vec<_>) = left.partition(|r| after(r) <= now);
        let mut next = waiting.into_iter().map(after).min();
        let held = self.held.ids();
        let (held, due): (Vec<u128>, Vec<u128>) =
            due.iter().map(|r| r.id).partition(|id| held.contains(id));
        if !held.is_empty() || due.len() > SWEEP {
            let again = later(now, SWEEP_AGAIN);
            next = Some(next.map_or(again, |n| n.min(again)));
        }
        for some in due[..due.len().min(SWEEP)].chunks(DELETES) {
            self.tenure.check()?;
            let (blob, bucket) = (&self.storage.blob, self.bucket);
            let delete = |&id| async move {
                let key = sst_key(bucket, id);
                blob.delete(&key, Priority::Background).await.map(|()| id)
            };
            for done in join_all(some.iter().map(delete)).await {
                self.deleted.insert(done?);
            }
        }
        Ok(next)
    }

    /// When a compaction that failed may be tried again, if the files still call for one. They may
    /// not: a try whose answer was lost can have done its work.
    pub fn retry(&mut self, oldest: Option<Timestamp>) -> Option<Timestamp> {
        if self.failed.0 > 0 && self.wanted(oldest).is_none() {
            self.failed = (0, Timestamp::ZERO);
        }
        (self.failed.0 > 0).then_some(self.failed.1)
    }
}
