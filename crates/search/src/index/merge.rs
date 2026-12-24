//! Merging segments of a [`SearchIndex`].

use std::ops::Range;
use std::sync::{Arc, MutexGuard};

use lucene_index::index_writer::IndexWriter;
use lucene_mvcc::SegmentStats;
use lucene_store::Directory;

use pscale_cache::Cache;
use pscale_sst::Keyring;

use super::runs::{Run, Runs, SegmentId};
use super::{IndexError, Live, Refused, Result, SearchIndex, cost, guarded, lock};
use crate::PackDirectory;
use crate::open::open;
use crate::set::Segment;

/// Segments that lie beside each other, whole in memory, for [`SearchIndex::merge`].
pub struct Sources {
    of: Vec<SegmentId>,
    dirs: Vec<Arc<PackDirectory>>,
}

/// Where these lie in [`Runs::saved`], if they do, beside each other.
fn place(runs: &Runs, of: &[SegmentId]) -> Option<usize> {
    runs.saved.windows(of.len().max(1)).position(|w| {
        // Of a run that was written more than once the set names one, which `follow` kept.
        let ids = w.iter().map(|r| r.segments.first().map(Segment::id));
        ids.eq(of.iter().copied().map(Some))
    })
}

fn stale() -> IndexError {
    IndexError::Stale("what was merged is gone")
}

impl SearchIndex {
    /// How many segments a search goes through, about: the buffers count as one.
    pub fn count_segments(&self) -> Result<usize> {
        let (live, _) = self.live()?;
        let runs = lock(&live.runs);
        Ok(runs.saved.len() + runs.unsaved.len() + 1)
    }

    /// What each segment holds that the set names, oldest first, and how much of it a merge
    /// under `horizon` leaves out.
    pub fn segments(&self, horizon: u64) -> Result<Vec<SegmentStats>> {
        let (live, _) = self.live()?;
        let runs = lock(&live.runs);
        let mut stats = guarded(|| Ok(live.inner.segments(horizon)))?;
        stats.truncate(runs.saved.len());
        Ok(stats)
    }

    /// The segments `of` those the set names, to merge them. Those that are read by page are read whole for
    /// it, from NVMe where that has them: a merge writes, so it reads nothing that could be zeros.
    pub async fn sources(
        &self,
        cache: &Cache,
        keys: &dyn Keyring,
        of: Range<usize>,
    ) -> Result<Sources> {
        let (live, _) = self.live()?;
        let mut sources = Sources {
            of: Vec::new(),
            dirs: Vec::new(),
        };
        let mut placed = Vec::new();
        {
            let runs = lock(&live.runs);
            // Or it would be read for nothing.
            runs.may_merge()?;
            let merged = runs.saved.get(of).filter(|r| !r.is_empty());
            for run in merged.ok_or_else(stale)? {
                // One that is written more than once is of a merge that the set lacks.
                let segment = run.segments.first().ok_or_else(stale)?;
                sources.of.push(segment.id());
                sources.dirs.push(Arc::clone(&run.dir));
                placed.extend(run.dir.space().map(|_| segment.at));
            }
        }
        let read = open(cache, keys, &self.files.room, &placed).await;
        let mut read = self.or_revoked(read.map_err(IndexError::from))?.into_iter();
        for dir in &mut sources.dirs {
            if dir.space().is_some() {
                *dir = Arc::new(read.next().ok_or_else(stale)?);
            }
        }
        Ok(sources)
    }

    /// Merges `sources` into one, in memory, for
    /// [`SearchIndex::add_merged`], and searches that from now on. Commits, searches and seals
    /// go on meanwhile. On an error the index is as it was. One merge at a time: the next can
    /// begin once the set has this one.
    pub fn merge(&self, sources: Sources, horizon: u64) -> Result<()> {
        let (live, _) = self.live()?;
        let Sources { of: sources, dirs } = sources;
        let (heap, _writing) = {
            let mut runs = lock(&live.runs);
            runs.may_merge()?;
            let first = place(&runs, &sources).ok_or_else(stale)?;
            let merged = &runs.saved[first..first + sources.len()];
            let heap = merged.iter().map(|r| r.heap.bytes()).sum();
            let files = dirs.iter().flat_map(|d| d.sizes());
            let writing = self.hold(cost::merge(heap, files))?;
            runs.merging = true;
            (heap, writing)
        };
        let merged = self.write_merged(&live, &dirs, heap, horizon);
        drop(dirs);
        let (mut run, mut runs) = match merged {
            Ok(merged) => merged,
            Err(e) => {
                lock(&live.runs).merging = false;
                return match e {
                    IndexError::Refused(Refused::Revoked) => self.or_lose(Err(e)),
                    e => Err(e),
                };
            }
        };
        runs.merging = false;
        let of = place(&runs, &sources);
        // lucene-rust has it already: without its place the instance cannot go on.
        let first = self.or_lose(of.ok_or_else(stale))?;
        let last = first + sources.len();
        runs.horizon = runs.horizon.max(run.horizon);
        // A higher one that a seal raised meanwhile may have been lucene-rust's too.
        run.horizon = runs.horizon;
        run.sources = sources;
        let gone: Vec<Run> = runs.saved.splice(first..last, [run]).collect();
        let unwatched = live.paged.only(runs.saved.iter().map(|run| &run.dir));
        // Which is what takes a while.
        drop(runs);
        drop((gone, unwatched));
        Ok(())
    }

    /// The merged segment, and [`Runs`] locked from before lucene-rust searches it: a seal that
    /// looks for the segments after that finds this one, and is not to be written to a pack
    /// before `runs` says so.
    fn write_merged<'l>(
        &self,
        live: &'l Live,
        dirs: &[Arc<PackDirectory>],
        sources: usize,
        horizon: u64,
    ) -> Result<(Run, MutexGuard<'l, Runs>)> {
        let dir = self.directory();
        let of: Vec<&dyn Directory> = dirs.iter().map(|d| &**d as &dyn Directory).collect();
        let configure = &self.definition.configure;
        // Before the merge takes their place, so that nothing can fail once it has.
        let mut heap = self.hold(sources.saturating_mul(2))?;
        let mut began = false;
        let done = guarded(|| {
            let configure = |w: &mut IndexWriter<'_>| configure(w);
            let hold = || {
                began = true;
                lock(&live.runs)
            };
            live.inner
                .merge_holding(&of, &dir, horizon, configure, hold)
        });
        // Nobody knows then whether lucene-rust has it.
        let (merged, runs) = if began { self.or_lose(done) } else { done }?;
        // It has the keys and timestamps from the heads of what is searched: zeros, if these were closed.
        self.or_lose(self.files.check())?;
        let now = cost::small(cost::open(merged.versions + merged.ends, dir.sizes()));
        if now < heap.bytes() {
            // It only gets less, which does not fail.
            let _ = heap.resize(now);
        }
        let run = Run::written(merged.horizon, dir, heap);
        Ok((run, runs))
    }
}
