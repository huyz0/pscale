//! The segments of a [`SearchIndex`]: those the set names, and those it has yet to.

use std::collections::VecDeque;
use std::sync::Arc;

use super::{IndexError, Live, Refused, Result, SearchIndex, cost, guarded, lock};
use crate::memory::Held;
use crate::pack::PackRef;
use crate::set::{Index, Merge, Seal, Segment};
use crate::{PackDirectory, PackWriter};

pub(super) type SegmentId = (PackRef, u64);

/// A segment that a search reads.
pub(super) struct Run {
    /// Where it was written to, each time: the set names one of them, if any.
    pub(super) segments: Vec<Segment>,
    /// Those the set names as long as it does not name this one, which merged them.
    pub(super) sources: Vec<SegmentId>,
    /// Snapshots below it do not find all they see.
    pub(super) horizon: u64,
    pub(super) dir: Arc<PackDirectory>,
    /// What lucene-rust has of it on the heap.
    pub(super) heap: Held,
}

impl Run {
    pub(super) fn saved(segment: Segment, dir: PackDirectory, heap: Held) -> Self {
        Run {
            segments: vec![segment],
            sources: Vec::new(),
            horizon: 0,
            dir: Arc::new(dir),
            heap,
        }
    }

    pub(super) fn written(horizon: u64, dir: PackDirectory, heap: Held) -> Self {
        Run {
            segments: Vec::new(),
            sources: Vec::new(),
            horizon,
            dir: Arc::new(dir),
            heap,
        }
    }

    /// What the set names it by, once it does.
    pub(super) fn is(&self, segment: &Segment) -> bool {
        self.segments.iter().any(|s| s.id() == segment.id())
    }

    /// The set has it, as `segment`.
    pub(super) fn named(&mut self, segment: Segment) {
        self.sources.clear();
        self.segments = vec![segment];
    }

    fn unwritten(&self) -> Unwritten {
        Unwritten {
            dir: Arc::clone(&self.dir),
            heap: self.heap.bytes() as u64,
            sources: self.sources.clone(),
            horizon: self.horizon,
        }
    }
}

/// What the set lacks of a [`Run`], to write it to a pack without holding on to [`Runs`].
struct Unwritten {
    dir: Arc<PackDirectory>,
    heap: u64,
    sources: Vec<SegmentId>,
    horizon: u64,
}

impl Unwritten {
    fn write(&self, live: &Live, pack: &mut PackWriter<'_>) -> Result<Segment> {
        let segment = Segment {
            at: self.dir.seal_into(pack)?,
            heap: self.heap,
        };
        let mut runs = lock(&live.runs);
        let Runs { saved, unsaved, .. } = &mut *runs;
        let mut all = saved.iter_mut().chain(unsaved.iter_mut().map(|(_, r)| r));
        // Nobody took it away: that is for whoever has `sealing`, as this does.
        if let Some(run) = all.find(|r| Arc::ptr_eq(&r.dir, &self.dir)) {
            run.segments.push(segment);
        }
        Ok(segment)
    }

    fn write_merge(self, live: &Live, pack: &mut PackWriter<'_>) -> Result<Merge> {
        Ok(Merge {
            merged: self.write(live, pack)?,
            sources: self.sources,
            horizon: self.horizon,
        })
    }
}

pub(super) struct Runs {
    /// In the set, or merged from such.
    pub(super) saved: Vec<Run>,
    /// Windows that were sealed since, and where each ends.
    pub(super) unsaved: VecDeque<(u64, Run)>,
    /// Where the windows end that wait for a seal.
    pub(super) windows: VecDeque<u64>,
    /// Where the last window ended, also one that no commit was in.
    pub(super) frozen: u64,
    /// The set's [`Index::reached`](crate::Index::reached).
    pub(super) reached: u64,
    /// The highest that anything was sealed or merged under, here or in what the set has:
    /// raised before lucene-rust's is, so that what a seal or merge says is never too low.
    pub(super) horizon: u64,
    /// A merge is under way.
    pub(super) merging: bool,
    /// Segments could not be read by page: they stay whole until the set changes, so that not every call
    /// of [`SearchIndex::follow`] reads them once more.
    pub(super) unread: bool,
}

impl Runs {
    pub(super) fn new(saved: Vec<Run>, index: &Index) -> Self {
        let reached = index.reached;
        Runs {
            saved,
            unsaved: VecDeque::new(),
            windows: VecDeque::new(),
            frozen: reached,
            reached,
            horizon: index.horizon,
            merging: false,
            unread: false,
        }
    }

    /// It has all that the set's `index` has.
    pub(super) fn saw(&mut self, index: &Index) {
        self.unread &= self.reached == index.reached;
        self.reached = index.reached;
        self.horizon = self.horizon.max(index.horizon);
    }

    /// Refuses a merge while another is under way, or the set lacks one.
    pub(super) fn may_merge(&self) -> Result<()> {
        if self.merging || self.saved.iter().any(|r| !r.sources.is_empty()) {
            return Err(IndexError::Stale("another merge is under way"));
        }
        Ok(())
    }

    /// The merge that the set lacks.
    fn merged(&self) -> Option<Unwritten> {
        let merged = self.saved.iter().find(|r| !r.sources.is_empty());
        merged.map(Run::unwritten)
    }
}

impl SearchIndex {
    /// Writes the windows that end at `position` or before it as segments, in memory, for
    /// [`SearchIndex::add_to`], and searches those from now on. Versions that no snapshot from
    /// `horizon` on sees are left out. On an error the instance is lost, and the fold goes on
    /// without it.
    pub fn seal(&self, position: u64, horizon: u64) -> Result<()> {
        let (live, _) = self.live()?;
        let _sealing = lock(&live.sealing);
        loop {
            let end = {
                let mut runs = lock(&live.runs);
                let end = runs.windows.front().copied();
                let Some(end) = end.filter(|w| *w <= position) else {
                    return Ok(());
                };
                runs.horizon = runs.horizon.max(horizon);
                end
            };
            let sealed = self.or_lose(self.seal_one(&live, horizon))?;
            let mut runs = lock(&live.runs);
            if let Some(mut run) = sealed {
                // It went by that of a merge, if that was higher.
                run.horizon = runs.horizon;
                runs.unsaved.push_back((end, run));
            }
            runs.windows.pop_front();
        }
    }

    fn seal_one(&self, live: &Live, horizon: u64) -> Result<Option<Run>> {
        let fields = self.definition.schema.fields().len();
        let _writing = self.hold(cost::seal(
            live.inner.buffered(),
            fields,
            live.inner.buffered_bytes(),
            live.inner.buffered_ends_bytes(),
        ))?;
        let dir = self.directory();
        let configure = &self.definition.configure;
        let sealed = guarded(|| live.inner.seal_with(&dir, horizon, |w| configure(w)))?;
        // The ends in it are of versions that heads have.
        self.files.check()?;
        live.settle()?;
        let Some(stats) = sealed else {
            return Ok(None);
        };
        let heap = cost::open(stats.versions + stats.ends, dir.sizes());
        let heap = self.hold(cost::small(heap))?;
        Ok(Some(Run::written(horizon, dir, heap)))
    }

    /// Gives `done` back. After a revoke the instance is lost.
    pub(super) fn or_revoked<T>(&self, done: Result<T>) -> Result<T> {
        if let Err(IndexError::Refused(Refused::Revoked)) = &done {
            self.lose(Refused::Revoked);
        }
        done
    }

    /// Writes what the set lacks up to `position` to `pack`, and says so for the fold's edit:
    /// for the set to take ([`IndexSet::fold`](crate::IndexSet::fold)) once the pack is stored.
    /// A pack that is lost, or an edit, is made up for by the next call.
    pub fn add_to(&self, pack: &mut PackWriter<'_>, position: u64) -> Result<Seal> {
        let (live, _) = self.live()?;
        let _sealing = lock(&live.sealing);
        let runs = lock(&live.runs);
        let sealed = runs.windows.front().is_none_or(|w| *w > position);
        if !sealed || position > runs.frozen {
            return Err(IndexError::TooEarly);
        }
        let mut seal = Seal {
            build: self.build,
            log: self.log,
            from: runs.reached,
            to: position,
            segments: Vec::new(),
            horizon: 0,
            merge: None,
        };
        let merged = runs.merged();
        let unsaved = runs.unsaved.iter().take_while(|(end, _)| *end <= position);
        let unsaved: Vec<Unwritten> = unsaved.map(|(_, run)| run.unwritten()).collect();
        drop(runs);
        let merge = merged.map(|run| run.write_merge(&live, pack));
        seal.merge = self.or_revoked(merge.transpose())?;
        for run in unsaved {
            let segment = self.or_revoked(run.write(&live, pack))?;
            seal.segments.push(segment);
            seal.horizon = seal.horizon.max(run.horizon);
        }
        Ok(seal)
    }

    /// Writes the last merge to `pack`, if the set does not have it yet, for an edit of its own
    /// ([`IndexSet::merge`](crate::IndexSet::merge)). The next fold's seal brings it too
    /// ([`Seal::merge`](crate::Seal::merge)): of the two edits the set takes the first. After
    /// the other is refused, call [`SearchIndex::follow`] and [`SearchIndex::add_to`] again.
    pub fn add_merged(&self, pack: &mut PackWriter<'_>) -> Result<Option<Merge>> {
        let (live, _) = self.live()?;
        let _sealing = lock(&live.sealing);
        let merged = lock(&live.runs).merged();
        let merge = merged.map(|run| run.write_merge(&live, pack));
        self.or_revoked(merge.transpose())
    }
}
