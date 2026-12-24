//! [`SearchIndex`]: one bucket's part of an index, open on one node.
//!
//! Its caller is the one that applies the bucket's log: it hands over each commit, ends a window
//! where the log says so ([`SearchIndex::freeze`]), and tells what became of the
//! [`IndexSet`] ([`SearchIndex::follow`]). Those three come one at a time;
//! searches, seals and merges run beside them. While one of those is under way, taking over a set
//! may be [`IndexError::Busy`], and is tried again with the next commit.
//!
//! An instance that misses a commit, or cannot seal, does not mend itself: it lets go of
//! everything and is opened again from the set, then takes every commit after
//! [`Index::reached`](crate::Index::reached), before any new one.

mod build;
mod cost;
mod error;
mod files;
mod follow;
mod merge;
mod runs;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};

use lucene_index::index_writer::IndexWriter;
use lucene_mvcc::{Change, KeyRange, OpenOptions, Schema, Snapshot, VersionedIndex};
use lucene_store::Directory;
use pscale_blob::BlobError;
use pscale_cache::Cache;
use pscale_sst::Keyring;
use pscale_sst::bound::Role;

pub use build::Build;
pub use error::{IndexError, Refused, Result};
pub use files::Files;
pub use merge::Sources;

use crate::PackDirectory;
use crate::memory::Held;
use crate::set::{Index, IndexKey, IndexSet, State};
use files::Paged;
use runs::{Run, Runs};

/// Sets up the writer of each segment: a vector field's format, for one.
type Configure =
    dyn Fn(&mut IndexWriter<'_>) -> lucene_index::index_writer::Result<()> + Send + Sync;

/// What an index indexes, and how.
#[derive(Clone)]
pub struct Definition {
    schema: Schema,
    configure: Arc<Configure>,
    build_limit: usize,
}

impl Definition {
    /// An index of these fields.
    pub fn new(schema: Schema) -> Self {
        Definition {
            schema,
            configure: Arc::new(|_| Ok(())),
            build_limit: usize::MAX,
        }
    }

    /// Has `configure` set up the writer of each segment.
    #[must_use]
    pub fn with_writer(
        mut self,
        configure: impl Fn(&mut IndexWriter<'_>) -> lucene_index::index_writer::Result<()>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        self.configure = Arc::new(configure);
        self
    }

    /// Gives a build up once the changes it keeps for the rows from before it take more than
    /// `bytes`.
    #[must_use]
    pub fn with_build_limit(mut self, bytes: usize) -> Self {
        self.build_limit = bytes;
        self
    }

    /// The fields.
    pub fn schema(&self) -> &Schema {
        &self.schema
    }

    /// Whether a build that `inner` waits for goes on.
    fn fits(&self, inner: &VersionedIndex) -> Result<()> {
        if inner.building_bytes() > self.build_limit {
            return Err(Refused::Invalid.into());
        }
        Ok(())
    }

    fn open(&self, dirs: &[&dyn Directory], options: OpenOptions) -> Result<VersionedIndex> {
        let schema = self.schema.clone();
        guarded(|| VersionedIndex::open_with(schema, dirs, options))
    }
}

/// Runs lucene-rust, which may panic on what it did not expect: the node goes on.
fn guarded<T>(run: impl FnOnce() -> lucene_mvcc::Result<T>) -> Result<T> {
    let done = catch_unwind(AssertUnwindSafe(run));
    done.map_err(|_| IndexError::Panicked)?.map_err(Into::into)
}

pub(crate) fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What an instance holds while it serves. Searches under way keep it.
struct Live {
    inner: VersionedIndex,
    buffers: Mutex<Buffers>,
    /// Held by whoever seals, writes to a pack or follows the set. It comes before `runs`.
    sealing: Mutex<()>,
    /// Never held for long: commits wait for it where a window ends.
    runs: Mutex<Runs>,
    paged: Paged,
}

/// The memory of what waits for a seal.
struct Buffers {
    held: Held,
    /// What a commit under way may add, which lucene-rust does not count yet.
    coming: usize,
}

impl Live {
    /// Holds what the buffers take now.
    fn settle(&self) -> Result<()> {
        let mut buffers = lock(&self.buffers);
        let bytes = self.inner.buffered_bytes() + self.inner.building_bytes();
        let bytes = cost::buffers(bytes).saturating_add(buffers.coming);
        Ok(buffers.held.resize(bytes)?)
    }
}

enum Phase {
    Open { live: Arc<Live>, current: bool },
    Lost(Refused),
}

/// See the module documentation.
pub struct SearchIndex {
    files: Files,
    definition: Definition,
    key: IndexKey,
    /// The set's, as it was opened: of another build or log it takes nothing.
    build: u64,
    log: u64,
    /// The set's [`IndexSet::shift`].
    shift: u64,
    phase: RwLock<Phase>,
}

impl SearchIndex {
    /// Opens the index `key` of `set`. It gives no search until it took the commits after
    /// [`Index::reached`] and [`SearchIndex::caught_up`] was called.
    pub async fn open(
        cache: &Cache,
        keys: &dyn Keyring,
        files: &Files,
        definition: &Definition,
        set: &IndexSet,
        key: IndexKey,
    ) -> Result<Self> {
        let index = set.get(key).ok_or(IndexError::Stale("it is gone"))?;
        if index.state == State::Invalid {
            return Err(Refused::Invalid.into());
        }
        let room = &files.room;
        if key.0 != room.db() {
            return Err(pscale_sst::Error::Internal("a search index in another's room").into());
        }
        let options = OpenOptions {
            range: range(index, keys)?,
            built_from: index.built_from,
            building: index.state == State::Building,
        };
        // Before the files, so that an index that does not fit reads nothing.
        let buffers = room.memory().hold(cost::INDEX)?;
        let heap: Vec<Held> = index
            .segments
            .iter()
            .map(|s| room.memory().hold(cost::small(s.heap)))
            .collect::<std::result::Result<_, _>>()?;
        let placed: Vec<_> = index.segments.iter().map(|s| s.at).collect();
        let dirs = files.open(cache, keys, &placed).await?;
        let of: Vec<&dyn Directory> = dirs.iter().map(|d| d as &dyn Directory).collect();
        let inner = definition.open(&of, options)?;
        let runs = index.segments.iter().zip(dirs).zip(heap);
        let runs = runs.map(|((segment, dir), heap)| Run::saved(*segment, dir, heap));
        let runs = Runs::new(runs.collect(), index);
        let paged = Paged::default();
        let _none = paged.only(runs.saved.iter().map(|run| &run.dir));
        let live = Live {
            inner,
            paged,
            buffers: Mutex::new(Buffers {
                held: buffers,
                coming: 0,
            }),
            sealing: Mutex::new(()),
            runs: Mutex::new(runs),
        };
        definition.fits(&live.inner)?;
        // Of a build, it has the changes to rows from before it again.
        live.settle()?;
        files.check()?;
        Ok(SearchIndex {
            files: files.clone(),
            definition: definition.clone(),
            key,
            build: index.build,
            log: set.log(),
            shift: set.shift(),
            phase: RwLock::new(Phase::Open {
                live: Arc::new(live),
                current: false,
            }),
        })
    }

    /// Its database and id.
    pub fn key(&self) -> IndexKey {
        self.key
    }

    fn live(&self) -> Result<(Arc<Live>, bool)> {
        self.files.check()?;
        match &*self.phase.read().unwrap_or_else(PoisonError::into_inner) {
            Phase::Open { live, current } => Ok((Arc::clone(live), *current)),
            Phase::Lost(why) => Err((*why).into()),
        }
    }

    /// Lets go of everything, for `why` unless it did before.
    fn lose(&self, why: Refused) {
        let mut phase = self.phase.write().unwrap_or_else(PoisonError::into_inner);
        if let Phase::Open { .. } = &*phase {
            let live = std::mem::replace(&mut *phase, Phase::Lost(why));
            // Freeing it takes a while.
            drop(phase);
            drop(live);
        }
    }

    /// Gives `done` back; on an error the instance missed something and is lost.
    fn or_lose<T>(&self, done: Result<T>) -> Result<T> {
        if let Err(e) = &done {
            self.lose(match e {
                IndexError::Refused(why) => *why,
                _ => Refused::Behind,
            });
        }
        done
    }

    /// Whether it lacks nothing, or why it does not serve.
    pub fn state(&self) -> std::result::Result<(), Refused> {
        match self.live() {
            Ok((live, _)) if live.inner.is_building() => Err(Refused::Building),
            Ok((_, true)) => Ok(()),
            Ok((_, false)) => Err(Refused::CatchingUp),
            Err(IndexError::Refused(why)) => Err(why),
            Err(_) => Err(Refused::Behind),
        }
    }

    /// Applies one commit. It stands whatever comes of this: on an error the instance is lost.
    ///
    /// Commits come in the log's order, after an open those after [`Index::reached`] first. One
    /// that it has already changes nothing.
    pub fn apply(&self, ts: u64, changes: Vec<Change>) -> Result<()> {
        let (live, _) = self.live()?;
        let done = self.apply_to(&live, ts, changes);
        self.or_lose(done)
    }

    fn apply_to(&self, live: &Live, ts: u64, changes: Vec<Change>) -> Result<()> {
        let more = cost::changes(&changes);
        {
            let mut buffers = lock(&live.buffers);
            let bytes = buffers.held.bytes().saturating_add(more);
            buffers.held.resize(bytes)?;
            buffers.coming = more;
        }
        guarded(|| live.inner.apply(ts, changes))?;
        lock(&live.buffers).coming = 0;
        // The versions that these ended were looked for in heads.
        self.files.check()?;
        self.definition.fits(&live.inner)?;
        live.settle()
    }

    /// Ends a window of the log at `position`: the commits applied so far are of it, those after
    /// belong to the next. Every instance of the log ends the same ones. It is what a fold up to
    /// `position` seals.
    pub fn freeze(&self, position: u64) -> Result<()> {
        let (live, _) = self.live()?;
        let mut runs = lock(&live.runs);
        if position <= runs.frozen {
            return Ok(());
        }
        // The segments may have positions of an earlier log.
        let at = position.wrapping_add(self.shift);
        let frozen = guarded(|| live.inner.freeze(at));
        if self.or_lose(frozen)? {
            runs.windows.push_back(position);
        } else if live.inner.position().is_some_and(|last| last >= at) {
            // It took what the window holds for something the segments have.
            return self.or_lose(Err(IndexError::Stale("its segments are ahead of the log")));
        }
        runs.frozen = position;
        Ok(())
    }

    /// Every commit there is was applied: it searches from now on.
    pub fn caught_up(&self) {
        let mut phase = self.phase.write().unwrap_or_else(PoisonError::into_inner);
        if let Phase::Open { current, .. } = &mut *phase {
            *current = true;
        }
    }

    /// Gives `search` the index as of the commit timestamp `ts`, below which every commit was
    /// applied. A panic in it stays there.
    ///
    /// With [`Pages`](crate::Pages) it waits for what it reads: it is to be called on a thread that
    /// may, and not where [`Tasks`](crate::Tasks) run. If a page cannot be read the search ends with the
    /// error, whatever it found.
    pub fn search<T>(
        &self,
        ts: u64,
        search: impl FnOnce(&Snapshot) -> lucene_mvcc::Result<T>,
    ) -> Result<T> {
        let (live, current) = self.live()?;
        if !current {
            return Err(Refused::CatchingUp.into());
        }
        let (snapshot, watch) = self.files.watched(&live.paged, &live.inner, ts)?;
        let found = guarded(|| search(&snapshot));
        // What it read may have gone meanwhile, and what it found is not for anyone now.
        self.files.check()?;
        // Whatever it found, or failed with, where a page was not to be had.
        watch.map_or(Ok(()), |watch| watch.check().map_err(files::unread))?;
        found
    }

    /// Its database's key was revoked: no search or commit begins from now on. What is under way
    /// ends by itself, a write at its next bytes; its memory goes with the last of them. The
    /// cache counts it as pinned until it is dropped. Pages go at once, those of the database's other
    /// indexes too.
    pub fn revoke(&self) {
        if let Some(pages) = &self.files.pages {
            pages.close();
        }
        self.lose(Refused::Revoked);
    }

    /// Adds buffered vectors to their graphs, which commits do not wait for. Searches are right
    /// without it, but slower.
    pub fn maintain(&self) -> Result<()> {
        let (live, _) = self.live()?;
        guarded(|| live.inner.maintain())
    }

    /// Bytes of commits that wait for a seal.
    pub fn buffered_bytes(&self) -> usize {
        let live = self.live();
        live.map_or(0, |(live, _)| live.inner.buffered_bytes())
    }

    fn directory(&self) -> PackDirectory {
        PackDirectory::create(self.files.room.clone())
    }

    fn hold(&self, bytes: usize) -> std::result::Result<Held, BlobError> {
        self.files.room.memory().hold(bytes)
    }
}

/// The keys `index` is for.
fn range(index: &Index, keys: &dyn Keyring) -> Result<Option<KeyRange>> {
    let Index { start, end, .. } = index;
    if start.is_none() && end.is_none() {
        return Ok(None);
    }
    let start = start.as_ref().map(|b| b.open(Role::SearchStart, keys));
    let end = end.as_ref().map(|b| b.open(Role::SearchEnd, keys));
    Ok(Some(KeyRange {
        from: start.transpose()?.unwrap_or_default(),
        to: end.transpose()?,
    }))
}
