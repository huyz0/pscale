//! Keeping a [`SearchIndex`] with the set, whichever instance wrote what it names.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::{Arc, TryLockError};

use lucene_store::Directory;
use pscale_cache::Cache;
use pscale_sst::Keyring;

use super::runs::{Run, Runs, SegmentId};
use super::{IndexError, Live, Refused, Result, SearchIndex, cost, guarded, lock};
use crate::PackDirectory;
use crate::memory::Held;
use crate::set::{Index, IndexSet, Segment, State};

/// One thing to do to have what the set names. The numbers are of [`Runs::saved`] as the steps
/// before it leave that.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    /// The rows from before the build are in these.
    Complete(Vec<Segment>),
    /// The set has the merge, by this name.
    Confirm(usize, Segment),
    /// Another instance merged these.
    Replace(Range<usize>, Segment),
    /// The set has the oldest window sealed here, by this name.
    Promote(Segment),
    /// Another instance sealed the oldest window.
    Attach(Segment),
    /// This is still whole in memory, as it was written here, and is to be read by page now.
    Page(Segment),
}

const LOST: IndexError = IndexError::Stale("its segments are others");

/// How many of the set's segments, from the first of `named` on, `run` stands for: none if they
/// are others.
fn stands_for(run: &Run, named: &[Segment]) -> usize {
    if named.first().is_some_and(|s| run.is(s)) {
        return 1;
    }
    let n = run.sources.len();
    let merged = named.get(..n).unwrap_or_default();
    let same = merged
        .iter()
        .map(Segment::id)
        .eq(run.sources.iter().copied());
    if same { n } else { 0 }
}

fn plan(runs: &Runs, index: &Index, building: bool) -> Result<Vec<Step>> {
    let mut steps = Vec::new();
    let mut named = &index.segments[..];
    if building && index.state == State::Ready {
        // But for a merge of this instance's, nothing else may have changed since: what is new
        // could be of a window too.
        let known = |r: &Run| match named.iter().any(|s| r.is(s)) {
            true => 1,
            false => r.sources.len().max(1),
        };
        let known = runs.saved.iter().map(known).sum();
        let (first, rest) = named.split_at(named.len().checked_sub(known).ok_or(LOST)?);
        if index.reached != runs.reached {
            return Err(LOST);
        }
        steps.push(Step::Complete(first.to_vec()));
        named = rest;
    }
    let offset = match steps.first() {
        Some(Step::Complete(first)) => first.len(),
        _ => 0,
    };
    let mut at = offset;
    let mut saved = &runs.saved[..];
    while let Some((run, rest)) = saved.split_first() {
        let n = stands_for(run, named);
        if n > 0 {
            // A merge of its own, which the set has now.
            if !run.sources.is_empty() && run.is(&named[0]) {
                steps.push(Step::Confirm(at, named[0]));
            }
            (named, saved) = (&named[n..], rest);
        } else {
            // One that took the place of this run and of all up to the next that is still there.
            let (merged, after) = named.split_first().ok_or(LOST)?;
            let gone = saved.iter().position(|r| stands_for(r, after) > 0);
            let gone = gone.unwrap_or(saved.len());
            steps.push(Step::Replace(at..at + gone, *merged));
            (named, saved) = (after, &saved[gone..]);
        }
        at += 1;
    }
    if index.reached < runs.reached || (index.reached == runs.reached && !named.is_empty()) {
        return Err(LOST);
    }
    let mut unsaved = runs.unsaved.iter();
    for segment in named {
        steps.push(match unsaved.next() {
            Some((_, run)) if run.is(segment) => Step::Promote(*segment),
            Some(_) => return Err(LOST),
            None => Step::Attach(*segment),
        });
    }
    // What is left here is of later windows.
    let attached = steps
        .iter()
        .filter(|s| matches!(s, Step::Attach(_)))
        .count();
    let left = unsaved
        .map(|(end, _)| end)
        .chain(runs.windows.iter().skip(attached));
    if left.into_iter().any(|end| *end <= index.reached) {
        return Err(LOST);
    }
    Ok(steps)
}

impl Step {
    /// Whether lucene-rust does it only between merges.
    fn waits(&self) -> bool {
        match self {
            // Also without any segments.
            Step::Complete(_) | Step::Replace(..) | Step::Attach(_) | Step::Page(_) => true,
            Step::Confirm(..) | Step::Promote(_) => false,
        }
    }

    /// The segments that have to be opened for it.
    fn opens(&self) -> &[Segment] {
        match self {
            Step::Complete(segments) => segments,
            Step::Replace(_, s) | Step::Attach(s) | Step::Page(s) => std::slice::from_ref(s),
            Step::Confirm(..) | Step::Promote(_) => &[],
        }
    }
}

/// Segments opened for the steps, by id.
type Opened = BTreeMap<SegmentId, (Segment, PackDirectory, Held)>;

fn take(opened: &mut Opened, segment: &Segment) -> Result<Run> {
    let (segment, dir, heap) = opened.remove(&segment.id()).ok_or(LOST)?;
    Ok(Run::saved(segment, dir, heap))
}

impl SearchIndex {
    /// Takes over what the edits of the set brought, by this instance or another: segments of
    /// windows, merges, the end of the build. Call it with every set that a commit or a fold
    /// leads to, once the log was applied up to its position; with one that holds nothing new it
    /// does nothing. An instance that cannot follow is lost; one that is [`IndexError::Busy`] or
    /// could not read is as it was, and to be called again. What it wrote itself it reads by page once the
    /// set has it, if that is how the pack has it. That goes last: if it cannot be read the rest is done, and it stays
    /// whole until the set changes again.
    pub async fn follow(&self, cache: &Cache, keys: &dyn Keyring, set: &IndexSet) -> Result<()> {
        let (live, _) = self.live()?;
        let index = match set.get(self.key) {
            Some(i) if i.state == State::Invalid => {
                return self.or_lose(Err(Refused::Invalid.into()));
            }
            Some(i) if i.build == self.build && set.log() == self.log => i,
            _ => return self.or_lose(Err(IndexError::Stale("it was built anew"))),
        };
        if index.reached > lock(&live.runs).frozen {
            return Err(IndexError::TooEarly);
        }
        let mut opened = Opened::new();
        loop {
            // What it let go of, dropped after the locks: that takes a while.
            let _gone: Vec<Arc<PackDirectory>>;
            let (paging, missing): (bool, Vec<Segment>) = {
                let _sealing = match live.sealing.try_lock() {
                    Err(TryLockError::WouldBlock) => return Err(IndexError::Busy),
                    Err(TryLockError::Poisoned(e)) => e.into_inner(),
                    Ok(guard) => guard,
                };
                let mut runs = lock(&live.runs);
                let mut steps = self.or_lose(plan(&runs, index, live.inner.is_building()))?;
                let paging = steps.is_empty();
                if paging {
                    runs.saw(index);
                    if runs.merging || runs.unread {
                        // There is always a next time.
                        return Ok(());
                    }
                    steps = self.to_page(&runs);
                    if steps.is_empty() {
                        return Ok(());
                    }
                }
                // lucene-rust takes a segment in only after the merge, which waits for `runs`.
                if runs.merging && steps.iter().any(Step::waits) {
                    return Err(IndexError::Busy);
                }
                let needed = steps.iter().flat_map(Step::opens);
                let missing = needed.filter(|s| !opened.contains_key(&s.id()));
                let missing: Vec<Segment> = missing.copied().collect();
                if missing.is_empty() {
                    let done = self.take(&live, &mut runs, steps, &mut opened);
                    _gone = self.or_lose(done)?;
                    // Under the same hold: a seal says from where on it goes.
                    runs.saw(index);
                    runs.unread &= paging;
                    continue;
                }
                (paging, missing)
            };
            // A merge that ends here meanwhile may change what is needed.
            let read = self.read(cache, keys, &missing).await;
            if paging && read.is_err() {
                lock(&live.runs).unread = true;
            }
            opened.extend(self.or_revoked(read)?);
        }
    }

    /// What the set names and this instance has whole, though it would open it by page.
    fn to_page(&self, runs: &Runs) -> Vec<Step> {
        let whole = runs.saved.iter().filter(|r| r.dir.space().is_none());
        // A merge that the set lacks is yet to be written, from memory.
        let named = whole.filter(|r| r.sources.is_empty());
        let named = named.filter_map(|r| r.segments.first());
        let paged = named.filter(|s| self.files.pages(&s.at));
        paged.copied().map(Step::Page).collect()
    }

    async fn read(
        &self,
        cache: &Cache,
        keys: &dyn Keyring,
        segments: &[Segment],
    ) -> Result<Vec<(SegmentId, (Segment, PackDirectory, Held))>> {
        let heap = |s: &Segment| self.hold(cost::small(s.heap));
        let heap: Vec<Held> = segments
            .iter()
            .map(heap)
            .collect::<std::result::Result<_, _>>()?;
        let placed: Vec<_> = segments.iter().map(|s| s.at).collect();
        let dirs = self.files.open(cache, keys, &placed).await?;
        let opened = segments.iter().zip(dirs).zip(heap);
        Ok(opened
            .map(|((s, dir), heap)| (s.id(), (*s, dir, heap)))
            .collect())
    }

    fn take(
        &self,
        live: &Live,
        runs: &mut Runs,
        steps: Vec<Step>,
        opened: &mut Opened,
    ) -> Result<Vec<Arc<PackDirectory>>> {
        let mut gone = Vec::new();
        let attach = |run: &Run| {
            live.paged.add(&run.dir);
            let dir: &PackDirectory = &run.dir;
            guarded(|| live.inner.attach(dir))
        };
        for step in steps {
            match step {
                Step::Complete(segments) => {
                    let first = segments.iter().map(|s| take(opened, s));
                    let first = first.collect::<Result<Vec<_>>>()?;
                    let dirs: Vec<Arc<PackDirectory>> =
                        first.iter().map(|r| Arc::clone(&r.dir)).collect();
                    dirs.iter().for_each(|dir| live.paged.add(dir));
                    let dirs: Vec<&dyn Directory> =
                        dirs.iter().map(|d| &**d as &dyn Directory).collect();
                    guarded(|| live.inner.complete(&dirs))?;
                    runs.saved.splice(0..0, first);
                }
                Step::Confirm(at, segment) => runs.saved[at].named(segment),
                Step::Replace(of, segment) => {
                    let run = take(opened, &segment)?;
                    attach(&run)?;
                    gone.extend(runs.saved.splice(of, [run]).map(|run| run.dir));
                }
                Step::Promote(segment) => {
                    let (_, mut run) = runs.unsaved.pop_front().ok_or(LOST)?;
                    run.named(segment);
                    runs.saved.push(run);
                }
                Step::Attach(segment) => {
                    let run = take(opened, &segment)?;
                    attach(&run)?;
                    runs.saved.push(run);
                    runs.windows.pop_front();
                }
                Step::Page(segment) => {
                    let paged = take(opened, &segment)?;
                    live.paged.add(&paged.dir);
                    let dir: &PackDirectory = &paged.dir;
                    let has = guarded(|| live.inner.reopen(dir))?;
                    let run = runs.saved.iter_mut().find(|r| r.is(&segment));
                    let run = run.filter(|_| has).ok_or(LOST)?;
                    gone.push(std::mem::replace(&mut run.dir, paged.dir));
                    run.heap = paged.heap;
                }
            }
        }
        gone.extend(live.paged.only(runs.saved.iter().map(|run| &run.dir)));
        self.files.check()?;
        live.settle()?;
        Ok(gone)
    }
}
