//! One leader's work on one bucket's files (decision OQ-58): loading the manifest, folding frozen
//! parts into L0, compacting, and deleting what no manifest names.
//!
//! A [`Folder`] lives for one [`Tenure`]: the term its node leads the group in. Its writes carry
//! that term, and it does nothing more once the tenure is over, so a job begun in an earlier term
//! cannot act in a later one. It never deletes an object a view still held on this node names.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use pscale_bucket::manifest::{MAX_RETIRED, Work};
use pscale_bucket::store::sst_key;
use pscale_bucket::{Loaded, Manifest, Manifests, Reach, View};
use pscale_clock::Timestamp;
use pscale_sst::Uncached;
use pscale_sst::zone::ZoneExtractor;

mod edit;
mod fold;
mod refuse;
mod search;

use crate::compact::dead::{self, Dead};
use crate::compact::{self, Job, Options, l0_files, plan, reads};
use crate::error::FoldError;
use crate::indexes::Indexes;
use crate::ledger::{Claim, Logged};
use crate::objects::{Files, Named, Object};
use crate::record::MAX_OUTPUTS;
use crate::settings::{Settings, Storage};
use crate::tenure::{Held, Tenure};

/// How long a compaction, or work on the search indexes, that failed waits: this, doubled for each failure in a row, to
/// [`RETRY_MOST`].
const RETRY_LEAST: Duration = Duration::from_secs(10);
const RETRY_MOST: Duration = Duration::from_secs(3600);
/// And no longer than this while L0 has as many files as it may: commits wait for that merge.
const RETRY_LATE: Duration = Duration::from_secs(60);
/// Deletes sent at once, and in one sweep.
const DELETES: usize = 16;
const SWEEP: usize = 1_024;
/// How soon a sweep looks again at an object that was due and held.
const SWEEP_AGAIN: Duration = Duration::from_secs(60);

/// How soon a merge for dead rows that something holds back is looked at again.
const HELD_AGAIN: Duration = Duration::from_secs(60);
/// And how much more reads are to waste before a merge that they paid for is, in nanoseconds of a core.
const LOOK_AGAIN: u64 = 1_000_000_000;
/// Times one edit is tried over manifests other leaders replaced meanwhile.
const EDITS: usize = 8;

/// Work that failed, some times in a row.
#[derive(Clone, Copy, Debug, Default)]
pub struct Failed {
    times: u32,
    until: Timestamp,
    /// The end of [`RETRY_LATE`].
    late: Timestamp,
}

impl Failed {
    /// Once more, until it is known to have gone well.
    pub fn again(&mut self, now: Timestamp) {
        let wait = RETRY_LEAST.saturating_mul(1 << self.times.min(16));
        self.until = later(now, wait.min(RETRY_MOST));
        self.late = later(now, wait.min(RETRY_LATE));
        self.times += 1;
    }

    /// As it was before the last [`again`](Self::again), whose wait is over.
    fn before(&self) -> Failed {
        Failed {
            times: self.times.saturating_sub(1),
            ..Failed::default()
        }
    }

    /// When it may be tried again, if it failed.
    pub fn next(&self) -> Option<Timestamp> {
        (self.times > 0).then_some(self.until)
    }
}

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

/// The horizon of a merge of `m`'s files for reads at or above `oldest`.
fn horizon(m: &Manifest, oldest: Option<Timestamp>) -> u64 {
    let oldest = oldest.map_or(u64::MAX, Timestamp::as_u64);
    oldest.min(m.folded_through)
}

/// A compaction worth doing, before its record is logged.
#[derive(Clone, Debug)]
pub struct Planned {
    job: Job,
    options: Options,
    /// Written with as little as can be at fault.
    plain: bool,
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
    built: Option<fold::Fresh>,
    indexes: Option<Arc<dyn Indexes>>,
    /// Folds' packs that the store refused in a row.
    packs_refused: u32,
    /// Deleted, still on the manifest's list.
    deleted: BTreeSet<Named>,
    /// What every manifest of another writer is held against.
    known: Logged,
    /// Until when files that fail on every node are written plain.
    plain: refuse::Plain,
    /// Compactions failed in a row, and when the next may start.
    failed: Failed,
    /// The same for work on the search indexes.
    jobs_failed: Failed,
    /// L0 as a compaction that made it no smaller left it: another would do the same.
    stuck: Vec<u128>,
    /// What is dead in the files of `base`.
    dead: Dead,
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
            indexes: None,
            packs_refused: 0,
            deleted: BTreeSet::new(),
            known: Logged::unheard(),
            failed: Failed::default(),
            plain: refuse::Plain::default(),
            jobs_failed: Failed::default(),
            stuck: Vec::new(),
            dead: Dead::default(),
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
    /// `MAX_FOLDS` no other is added.
    pub fn unreported(&self, installed: u64) -> usize {
        let folds = self.manifest().map_or(&[][..], |m| &m.folds);
        folds.iter().filter(|f| f.freeze_index > installed).count()
    }

    fn adopt(&mut self, base: Option<Loaded>) {
        self.view = base.as_ref().map(|b| {
            let s = &self.storage;
            let view = View::new(b.manifest.clone(), &s.cache, s.keys.clone());
            let view = Arc::new(view.counted_in(self.held.waste().clone()));
            self.held.add(&view);
            view
        });
        // A database whose key is revoked now stays out until the next manifest.
        self.dead = base.as_ref().map_or_else(Dead::default, |b| {
            let prices = &self.settings.dead.prices;
            Dead::of(&b.manifest.set, prices, &*self.storage.keys)
        });
        (self.base, self.loaded) = (base, true);
    }

    /// The compaction the files call for, for reads at or above `oldest`, the oldest snapshot
    /// open on this leader. None while deletes are far behind, since its inputs would join them,
    /// for a while after one failed, and if the last one could not make L0 smaller.
    pub fn compaction(&self, oldest: Option<Timestamp>, now: Timestamp) -> Option<Planned> {
        let may = now >= self.compact_again();
        let planned = may.then(|| self.wanted(oldest, now)).flatten();
        let waste = self.held.waste();
        if planned.is_none() && waste.is_due() {
            // Something else is in the way.
            waste.wait_for(LOOK_AGAIN);
        }
        planned
    }

    /// The earliest time for the next compaction, after one that failed.
    fn compact_again(&self) -> Timestamp {
        let most = self.settings.policy.l0_files_max;
        let late = self.manifest().is_some_and(|m| l0_files(&m.set) >= most);
        // Nobody waits for one that fails on every node.
        let late = late && !self.is_hopeless(Work::Merge);
        if late {
            self.failed.late
        } else {
            self.failed.until
        }
    }

    fn wanted(&self, oldest: Option<Timestamp>, now: Timestamp) -> Option<Planned> {
        let m = self.manifest()?;
        // Its claim covers packs as well.
        let packs = m.search.as_ref().map_or(0, |s| s.retired.len());
        if m.retired.len().max(packs) > MAX_RETIRED / 2 {
            return None;
        }
        let horizon = horizon(m, oldest);
        let policy = &self.settings.policy;
        let stuck = !self.stuck.is_empty() && self.stuck == l0(m);
        let job = (!stuck).then(|| plan(&m.set, policy, horizon)).flatten();
        let job = job.or_else(|| {
            let due = self.dead.due(&self.settings.dead, horizon)?;
            (due <= now.micros()).then(|| dead::whole(&m.set, policy.l0_files_max, horizon))?
        });
        let job = job.or_else(|| self.paid_by_reads(m, horizon))?;
        let read: u64 = job.inputs.iter().map(|e| e.meta.object_len).sum();
        // Outputs are cut past the target only, and zstd makes no output larger than its
        // inputs' share; twice that leaves room for cuts by tombstones and by keys.
        let mut options = self.settings.compact.clone();
        let mut may_write = read;
        let most = u64::from(MAX_OUTPUTS / 4);
        options.target_bytes = options.target_bytes.max(read.div_ceil(most)).max(1);
        options.max_bytes = options.max_bytes.max(options.target_bytes);
        let plain = self.writes_plain(Work::Merge, now);
        if plain {
            refuse::plain(&mut options.writer);
            // Files don't say how large their blocks are when opened.
            options.target_bytes = options.max_bytes;
            may_write = read.saturating_mul(refuse::GROWS);
        }
        let outputs = 2 * may_write.div_ceil(options.target_bytes) + 2;
        Some(Planned {
            job,
            options,
            plain,
            outputs: outputs.min(MAX_OUTPUTS.into()) as u32,
        })
    }

    /// The merge that reads have paid for by what they did in vain. If there is none, it is looked for again
    /// once they did as much as is missing.
    fn paid_by_reads(&self, m: &Manifest, horizon: u64) -> Option<Job> {
        if !self.settings.for_reads {
            return None;
        }
        let newest = m.set.ssts.iter().map(|e| e.meta.max_ts).max()?;
        let waste = self.held.waste();
        let wasted = waste.look(horizon, newest);
        let (policy, prices) = (&self.settings.policy, &self.settings.dead.prices);
        let paid = reads::paid(&m.set, policy, prices, wasted, horizon);
        paid.map_err(|more| waste.wait_for(more.max(1))).ok()
    }

    /// When to ask for a compaction again though nothing was committed: once dead rows are worth one.
    /// If an open snapshot still needs them then, each minute from then on; that takes no request.
    pub fn next_dead(&self, oldest: Option<Timestamp>, now: Timestamp) -> Option<Timestamp> {
        let m = self.manifest()?;
        let due = |horizon| self.dead.due(&self.settings.dead, horizon);
        let free = due(m.folded_through)?;
        let soon = later(now, HELD_AGAIN).micros();
        let at = due(horizon(m, oldest)).unwrap_or(u64::MAX);
        let at = at.min(free.max(soon));
        // Due and not planned: something else is in its way.
        let at = if at <= now.micros() { soon } else { at };
        Some(Timestamp::from_parts(
            at.min(later(Timestamp::ZERO, Duration::MAX).micros()),
            0,
        ))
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
        self.failed.again(now);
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
        let done = match done {
            Ok(done) => done,
            Err(e) => {
                return Err(self
                    .refused(Work::Merge, planned.plain, e, claims, now)
                    .await);
            }
        };
        let (mut applied, mut merged) = (false, Reach::New);
        let made = done.entries.len() + done.pins.len();
        self.edit(claims, now, |m| {
            applied = match done.edit(job, &mut m.set) {
                Ok(()) => true,
                Err(pscale_sst::Error::Stale(_)) => false,
                Err(e) => return Err(e.into()),
            };
            if applied {
                merged = match (job.level, m.set.ssts.len() == made) {
                    (0, _) => Reach::New,
                    (_, true) => Reach::Whole,
                    _ => Reach::IntoRun,
                };
                // One that left nothing to write says nothing of what is written.
                if !planned.plain && !done.outputs.is_empty() {
                    m.passed(Work::Merge);
                }
                m.gc_horizon = m.gc_horizon.max(job.horizon);
            }
            Ok(())
        })
        .await?;
        self.failed = Failed::default();
        if applied {
            self.held.waste().merged(merged);
        }
        let m = self.manifest().filter(|m| l0_files(&m.set) >= before);
        self.stuck = m.map_or_else(Vec::new, |m| l0(m));
        Ok(applied)
    }

    /// How many new files a read has to look in, but none if merging them can't make them fewer, or fails
    /// on every node: commits that waited for it would wait for ever.
    pub fn new_files(&self) -> usize {
        let m = self.manifest().filter(|m| self.stuck != l0(m));
        let fails = self.failed.times > 0 && self.is_hopeless(Work::Merge);
        let m = m.filter(|_| !fails);
        m.map_or(0, |m| l0_files(&m.set))
    }

    /// When a compaction that failed may be tried again, if the files still call for one. They may
    /// not: a try whose answer was lost can have done its work.
    pub fn retry(&mut self, oldest: Option<Timestamp>, now: Timestamp) -> Option<Timestamp> {
        if self.wanted(oldest, now).is_none() {
            self.failed = Failed::default();
        }
        self.failed.next().map(|_| self.compact_again())
    }
}
