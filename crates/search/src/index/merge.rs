//! Merging segments of a [`SearchIndex`].

use std::ops::Range;
use std::sync::{Arc, MutexGuard};

use lucene_index::index_writer::IndexWriter;
use lucene_mvcc::SegmentStats;
use lucene_store::Directory;

use super::runs::{Run, Runs, SegmentId};
use super::{IndexError, Live, Refused, Result, SearchIndex, cost, guarded, lock};
use crate::set::Segment;

fn stale() -> IndexError {
    IndexError::Stale("what was merged is gone")
}

impl SearchIndex {
    /// What each segment holds that the set names, oldest first, and how much of it a merge
    /// under `horizon` leaves out.
    pub fn segments(&self, horizon: u64) -> Result<Vec<SegmentStats>> {
        let (live, _) = self.live()?;
        let runs = lock(&live.runs);
        let mut stats = guarded(|| Ok(live.inner.segments(horizon)))?;
        stats.truncate(runs.saved.len());
        Ok(stats)
    }

    /// Merges the segments `of` those the set names into one, in memory, for
    /// [`SearchIndex::add_merged`], and searches that from now on. Commits, searches and seals
    /// go on meanwhile. On an error the index is as it was. One merge at a time: the next can
    /// begin once the set has this one.
    pub fn merge(&self, of: Range<usize>, horizon: u64) -> Result<()> {
        let (live, _) = self.live()?;
        let (sources, dirs, heap, _writing) = {
            let mut runs = lock(&live.runs);
            if runs.merging || runs.saved.iter().any(|r| !r.sources.is_empty()) {
                return Err(IndexError::Stale("another merge is under way"));
            }
            let merged = runs.saved.get(of).filter(|r| !r.is_empty());
            let merged = merged.ok_or_else(stale)?;
            // Of a run that was written more than once the set names one, which `follow` kept.
            let sources = merged.iter().filter_map(|r| r.segments.first());
            let sources: Vec<SegmentId> = sources.map(Segment::id).collect();
            let dirs: Vec<_> = merged.iter().map(|r| Arc::clone(&r.dir)).collect();
            let heap = merged.iter().map(|r| r.heap.bytes()).sum();
            let files = dirs.iter().flat_map(|d| d.sizes());
            let writing = self.hold(cost::merge(heap, files))?;
            runs.merging = true;
            (sources, dirs, heap, writing)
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
        let of = runs.saved.windows(sources.len()).position(|w| {
            let ids = w.iter().map(|r| r.segments.first().map(Segment::id));
            ids.eq(sources.iter().copied().map(Some))
        });
        // lucene-rust has it already: without its place the instance cannot go on.
        let first = self.or_lose(of.ok_or_else(stale))?;
        let last = first + sources.len();
        runs.horizon = runs.horizon.max(run.horizon);
        // A higher one that a seal raised meanwhile may have been lucene-rust's too.
        run.horizon = runs.horizon;
        run.sources = sources;
        runs.saved.splice(first..last, [run]);
        Ok(())
    }

    /// The merged segment, and [`Runs`] locked from before lucene-rust searches it: a seal that
    /// looks for the segments after that finds this one, and is not to be written to a pack
    /// before `runs` says so.
    fn write_merged<'l>(
        &self,
        live: &'l Live,
        dirs: &[Arc<crate::PackDirectory>],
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
        let now = cost::small(cost::open(merged.versions + merged.ends, dir.sizes()));
        if now < heap.bytes() {
            // It only gets less, which does not fail.
            let _ = heap.resize(now);
        }
        let run = Run::written(merged.horizon, dir, heap);
        Ok((run, runs))
    }
}
