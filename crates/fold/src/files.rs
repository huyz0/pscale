//! One bucket's files on one node: the manifest a new leader starts from, reads whose objects
//! another leader deleted, and the folder of each leadership in turn.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use futures_util::lock::Mutex;
use pscale_bucket::{
    Fence, FewRows, Found, Loaded, ManifestError, ManifestStore, Manifests, View, is_gone,
};
use pscale_clock::Timestamp;
use pscale_crypto::MacKey;
use pscale_sst::KeyRange;
use pscale_sst::zone::ZoneExtractor;

use crate::error::FoldError;
use crate::folder::Folder;
use crate::indexes::Indexes;
use crate::ledger::Logged;
use crate::maintain::{Host, Round, maintain};
use crate::settings::{Settings, Storage};
use crate::tenure::{Held, Tenure};

/// How often a read takes a newer manifest because its files are gone again.
const REPLACEMENTS: usize = 4;

/// Gives each bucket's search indexes.
pub type IndexesOf = Arc<dyn Fn(u64) -> Arc<dyn Indexes> + Send + Sync>;

/// What every bucket of a node uses.
#[derive(Clone)]
pub struct Shared<Z> {
    /// Where the SSTs are.
    pub storage: Storage,
    /// Where the manifests are.
    pub manifests: Arc<dyn ManifestStore>,
    /// The cell's integrity key.
    pub mac: Arc<MacKey>,
    /// This node.
    pub node: u64,
    /// How to fold and compact.
    pub settings: Settings,
    /// Reads zone maps out of rows.
    pub zones: Z,
    /// 128 random bits, each time.
    pub random: Arc<dyn Fn() -> u128 + Send + Sync>,
    /// The search indexes of each bucket, if there can be some.
    pub indexes: Option<IndexesOf>,
}

/// The files a scan reads in the place of ones another leader deleted ([`Files::replace`]). The
/// scan asks at every chunk: they stand in for the files its own leader still shows, and for no
/// others, since memory is let go for what a leader shows later.
#[derive(Debug, Default)]
pub struct Replaced(Option<(Arc<View>, Arc<View>)>);

impl Replaced {
    /// The files to read for those the leader `shows`.
    pub fn current(&self, shows: Arc<View>) -> Arc<View> {
        match &self.0 {
            Some((gone, now)) if Arc::ptr_eq(gone, &shows) => Arc::clone(now),
            _ => shows,
        }
    }

    /// `now` stands in for `gone`, and for what that stood in for.
    fn set(&mut self, gone: &Arc<View>, now: Arc<View>) {
        let shown = match self.0.take() {
            Some((shown, last)) if Arc::ptr_eq(&last, gone) => shown,
            _ => Arc::clone(gone),
        };
        self.0 = Some((shown, now));
    }
}

/// One bucket's files on this node, kept from leadership to leadership.
pub struct Files<Z> {
    bucket: u64,
    shared: Shared<Z>,
    held: Arc<Held>,
    /// The manifest as the leadership found it.
    first: Mutex<Option<(Fence, Option<Loaded>)>>,
    folder: Mutex<Option<Folder<Z>>>,
    new_files: AtomicUsize,
    indexes: Option<Arc<dyn Indexes>>,
}

impl<Z> std::fmt::Debug for Files<Z> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Files")
            .field("bucket", &self.bucket)
            .finish_non_exhaustive()
    }
}

impl<Z: ZoneExtractor + Clone> Files<Z> {
    /// `bucket`'s files.
    pub fn new(bucket: u64, shared: Shared<Z>) -> Self {
        // No merge takes fewer PUTs than two.
        let least = 2_000 * shared.settings.dead.prices.put;
        Self {
            bucket,
            indexes: shared.indexes.as_ref().map(|of| of(bucket)),
            shared,
            held: Arc::new(Held::waiting_for(least.max(1))),
            first: Mutex::new(None),
            folder: Mutex::new(None),
            new_files: AtomicUsize::new(0),
        }
    }

    /// The bucket.
    pub fn bucket(&self) -> u64 {
        self.bucket
    }

    fn manifests(&self) -> Manifests {
        let s = &self.shared;
        Manifests::new(
            s.manifests.clone(),
            s.storage.keys.clone(),
            s.mac.clone(),
            self.bucket,
            s.node,
            (s.random)() as u64,
        )
    }

    fn view(&self, l: &Loaded) -> View {
        let s = &self.shared.storage;
        let view = View::new(l.manifest.clone(), &s.cache, s.keys.clone());
        view.counted_in(self.held.waste().clone())
    }

    /// Shares `view`: no object it names is deleted while it is held.
    fn hold(&self, view: View) -> Arc<View> {
        let view = Arc::new(view);
        self.held.add(&view);
        view
    }

    /// The manifest the leadership `tenure` starts from: one request, whoever asks first. One
    /// that the log does not bear out is refused ([`Logged::check`]).
    async fn start(&self, tenure: &Tenure, known: &Logged) -> Result<Option<Loaded>, FoldError> {
        let mut first = self.first.lock().await;
        tenure.check()?;
        if let Some((fence, l)) = &*first
            && *fence == tenure.fence()
        {
            return Ok(l.clone());
        }
        let got = self.manifests().load(tenure.fence()).await?;
        tenure.check()?;
        known.check(got.as_ref().map(|l| &*l.manifest))?;
        *first = Some((tenure.fence(), got.clone()));
        Ok(got)
    }

    /// The files a new leader's reads go to, none if the bucket has none: they are the group's
    /// as of the start of `tenure`, so they are shown only while the leader knows no others.
    pub async fn load(
        &self,
        tenure: &Tenure,
        known: &Logged,
    ) -> Result<Option<Arc<View>>, FoldError> {
        let l = self.start(tenure, known).await?;
        Ok(l.map(|l| self.hold(self.view(&l))))
    }

    /// Its search indexes, if it can have some.
    pub fn indexes(&self) -> Option<&Arc<dyn Indexes>> {
        self.indexes.as_ref()
    }

    /// One round of the leader's work ([`maintain()`]), under `tenure`.
    pub async fn maintain<H: Host>(&self, tenure: &Tenure, host: &H) -> Result<Round, FoldError> {
        let mut slot = self.folder.lock().await;
        let fence = tenure.fence();
        if slot.as_ref().is_none_or(|f| f.tenure().fence() != fence) {
            // What an earlier leadership counted says nothing of now. What reads wasted before the first is what
            // may have brought it here.
            self.new_files.store(0, Relaxed);
            if slot.is_some() {
                self.held.waste().forget();
            }
            let known = host.work().known;
            let from = self.start(tenure, &known).await?;
            let s = &self.shared;
            let mut folder = Folder::new(
                s.storage.clone(),
                self.manifests(),
                tenure.clone(),
                s.settings.clone(),
                s.zones.clone(),
                self.held.clone(),
            )?;
            if let Some(indexes) = &self.indexes {
                folder = folder.with_indexes(Arc::clone(indexes));
            }
            folder.start(from, known);
            host.show(tenure, folder.view().cloned());
            *slot = Some(folder);
        }
        let folder = slot.as_mut().expect("just made");
        let done = maintain(host, folder).await;
        self.new_files.store(folder.new_files(), Relaxed);
        done
    }

    /// Whether reads did so much in vain that a merge may be due.
    pub fn is_wasteful(&self) -> bool {
        self.shared.settings.for_reads && self.held.waste().is_due()
    }

    /// How many new files the last round left that are still to be merged, whether it ended or failed.
    pub fn new_files(&self) -> usize {
        self.new_files.load(Relaxed)
    }

    /// The newest version of `key` in `files` at or before `ts`, as [`View::get`]; from the
    /// current manifest's files if another leader deleted those.
    pub async fn get(
        &self,
        files: &Arc<View>,
        key: &[u8],
        ts: Timestamp,
    ) -> Result<Option<Found>, FoldError> {
        // Nothing is counted for a read that finds its files, as nearly every one does.
        let (mut now, mut replaced) = (None, Replaced::default());
        for _ in 0..REPLACEMENTS {
            let files = now.as_ref().unwrap_or(files);
            match files.get(key, ts).await {
                Err(e) if is_gone(&e) => {
                    now = Some(self.replace(files, ts, &mut replaced).await?);
                }
                r => return Ok(r?),
            }
        }
        Err(FoldError::Contended)
    }

    /// [`Files::get`] for the first of `keys`, one at least, as [`View::get_many`].
    pub async fn get_many(
        &self,
        files: &Arc<View>,
        keys: &[&[u8]],
        ts: Timestamp,
        known: bool,
    ) -> Result<Vec<Option<Found>>, FoldError> {
        let (mut now, mut replaced) = (None, Replaced::default());
        for _ in 0..REPLACEMENTS {
            let files = now.as_ref().unwrap_or(files);
            match files.get_many(keys, ts, known).await {
                Err(e) if is_gone(&e) => {
                    now = Some(self.replace(files, ts, &mut replaced).await?);
                }
                r => return Ok(r?),
            }
        }
        Err(FoldError::Contended)
    }

    /// The rows of the first of `ranges`, as [`View::few`], and the files they were read in.
    pub async fn few(
        &self,
        files: &Arc<View>,
        ranges: &[KeyRange],
        ts: Timestamp,
    ) -> Result<(FewRows, Arc<View>), FoldError> {
        let (mut now, mut replaced) = (Arc::clone(files), Replaced::default());
        for _ in 0..REPLACEMENTS {
            match now.few(ranges, ts).await {
                Err(e) if is_gone(&e) => now = self.replace(&now, ts, &mut replaced).await?,
                r => return Ok((r?, now)),
            }
        }
        Err(FoldError::Contended)
    }

    /// The current files, for a read at `ts` that found objects of `gone` deleted; noted in
    /// `replaced`. They are read where `gone` was ([`View::instead_of`]). Refused with
    /// [`FoldError::Stale`] if a compaction dropped versions seen there.
    pub async fn replace(
        &self,
        gone: &Arc<View>,
        ts: Timestamp,
        replaced: &mut Replaced,
    ) -> Result<Arc<View>, FoldError> {
        let any = Fence {
            epoch: u64::MAX,
            term: u64::MAX,
        };
        let old = gone.manifest();
        let now = self.manifests().load(any).await?;
        // The manifest that named a missing object must have been replaced.
        let now = now
            .filter(|l| (l.manifest.fence.epoch, l.manifest.seq) > (old.fence.epoch, old.seq))
            .ok_or(ManifestError::Regressed)?;
        if gone.read_ts(ts) < now.manifest.gc_horizon {
            return Err(FoldError::Stale);
        }
        let now = self.hold(self.view(&now).instead_of(gone));
        replaced.set(gone, Arc::clone(&now));
        Ok(now)
    }
}
