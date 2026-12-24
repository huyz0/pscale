//! What a bucket's folder is given to do between two folds.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use pscale_bucket::manifest::{MAX_PACKS, MAX_SET};
use pscale_bucket::{Manifest, Search};
use pscale_clock::Timestamp;
use pscale_fold::indexes::{Done, Job, Sealed, Turn};
use pscale_fold::{Indexes, Rows};

use super::build::Building;
use super::open::Open;
use super::part::{Part, Plans, Work};
use super::task::{choose, nothing, task};
use super::{Edit, Meaning};
use crate::index::{IndexError, Refused, Result, lock};
use crate::open::keep;
use crate::set::{Index, IndexKey, Merge, State};
use crate::{IndexSet, PackRef, PackWriter, SearchIndex, Segment};

/// The builds that go on side by side, a turn each, so that a small one need not wait for a large one.
const BUILDS: usize = 4;

/// An index to begin, or to begin anew.
struct Begin {
    key: IndexKey,
    about: Arc<[u8]>,
    of: Arc<Meaning>,
}

/// Why a merge came to nothing.
enum Unmerged {
    /// The index is as it was.
    AsItWas(IndexError),
    /// It has the merged segment, which no pack has.
    Unwritten(IndexError),
}

impl From<Unmerged> for IndexError {
    fn from(of: Unmerged) -> Self {
        match of {
            Unmerged::AsItWas(e) | Unmerged::Unwritten(e) => e,
        }
    }
}

impl Part {
    /// Whether `key` is open here with all that its set may lack.
    pub(super) fn is_live(&self, key: IndexKey) -> Option<bool> {
        let Some(slot) = self.slot(key) else {
            return Some(false);
        };
        let open = slot.open.try_lock()?;
        Some(open.as_ref().is_some_and(Open::serves))
    }

    /// The set as it is to be after what needs no pack: without indexes that nobody wants, and
    /// with `begin`.
    fn edit(
        self: &Arc<Self>,
        drops: Vec<IndexKey>,
        begin: Option<Begin>,
        rows: Arc<dyn Rows>,
        at: Timestamp,
    ) -> Box<dyn Job> {
        let part = Arc::clone(self);
        task(0, move |_| {
            async move {
                let mut from = None;
                if let Some(Begin { key, about, of }) = begin {
                    // Without the lock on the plans, which the store's may not wait for.
                    let reading = rows.read(&of.range);
                    let mut plans = lock(&part.plans);
                    // Until it is seen to be complete.
                    plans.fails(key, Work::Build, at);
                    if let Ok(reading) = reading {
                        from = Some((key, about, reading.ts().as_u64()));
                        plans.builds.insert(key, Building::new(reading));
                    }
                }
                let snapshot = from.is_some();
                let edit = Edit::of(&part, move |set, at| {
                    if set.position() != at {
                        // It went by without the indexes: each lacks it.
                        set.fold(at, BTreeMap::new())?;
                    }
                    for key in &drops {
                        set.remove(*key);
                    }
                    match &from {
                        Some((key, about, ts)) if set.get(*key).is_some() => {
                            set.rebuild(*key, about, *ts, at).map(drop)
                        }
                        Some((key, about, ts)) => set.create(*key, about, *ts, at).map(drop),
                        None => Ok(()),
                    }
                });
                Some(Done {
                    packs: Vec::new(),
                    change: Some(edit),
                    snapshot,
                })
            }
            .boxed()
        })
    }

    /// Runs work on one index that ends with a pack. If it fails, others are not to wait for it.
    fn write<F>(self: &Arc<Self>, key: IndexKey, work: Work, at: Timestamp, run: F) -> Box<dyn Job>
    where
        F: for<'a> FnOnce(&'a Arc<Part>, u128) -> BoxFuture<'a, Result<Done>> + Send + 'static,
    {
        let part = Arc::clone(self);
        task(1, move |names| {
            async move {
                let done = run(&part, *names.first()?).await;
                let mut plans = lock(&part.plans);
                plans.turn = None;
                if done.is_err() {
                    plans.fails(key, work, at);
                } else if work == Work::Merge {
                    plans.failed.remove(&(key, work));
                }
                Some(done.unwrap_or_else(|_| nothing()))
            }
            .boxed()
        })
    }

    /// The next segment of the build of `key`, which `building` is.
    fn build(
        self: &Arc<Self>,
        key: IndexKey,
        build: u64,
        of: Arc<Meaning>,
        mut building: Building,
        at: Timestamp,
    ) -> Box<dyn Job> {
        self.write(key, Work::Build, at, move |part, name| {
            async move {
                let done = part.turn(key, build, &of, &mut building, name).await?;
                // Without it, whatever went wrong, it is begun anew.
                lock(&part.plans).builds.insert(key, building);
                Ok(done)
            }
            .boxed()
        })
    }

    /// Has the open index `key` give the set what that lacks.
    fn catch_up(
        self: &Arc<Self>,
        key: IndexKey,
        set: Arc<IndexSet>,
        at: Timestamp,
    ) -> Box<dyn Job> {
        self.write(key, Work::Build, at, move |part, name| {
            async move {
                let slot = part.slot(key).ok_or(Refused::Behind)?;
                let mut open = slot.open.lock().await;
                let o = open.take().ok_or(Refused::Behind)?;
                let o = o.follow(&part.node, &set).await?;
                let to = set.position();
                o.index.seal(to, 0)?;
                let done = part.pack(
                    name,
                    |pack| o.index.add_to(pack, to),
                    |s| {
                        let merged = s.merge.iter().map(|m| m.merged);
                        merged.chain(s.segments.iter().copied()).collect()
                    },
                    move |set, seal| set.catch_up(key, seal.clone()),
                )?;
                // With more than the set has room for it is closed, and so built anew.
                let now = Search {
                    set: set.encode(&part.node.mac)?.into(),
                    ..Search::default()
                };
                let change = done.change.as_ref().ok_or(Refused::Behind)?;
                let after = change.apply(Some(&now), to).ok_or(Refused::Behind)?;
                if after.packs.len() > MAX_PACKS || after.bytes.len() > MAX_SET {
                    return Err(Refused::Behind.into());
                }
                *open = Some(o);
                Ok(done)
            }
            .boxed()
        })
    }

    /// Merges the segments `of` those that `set` has for `key`.
    fn merge(
        self: &Arc<Self>,
        key: IndexKey,
        meaning: Arc<Meaning>,
        set: Arc<IndexSet>,
        of: Range<usize>,
        horizon: u64,
        at: Timestamp,
    ) -> Box<dyn Job> {
        self.write(key, Work::Merge, at, move |part, name| {
            async move {
                let slot = part.slot(key);
                let mut open = match &slot {
                    Some(slot) => Some(slot.open.lock().await),
                    None => None,
                };
                let here = open.as_mut().and_then(|o| o.take());
                if let Some(o) = here.filter(Open::serves) {
                    let o = o.follow(&part.node, &set).await?;
                    // Searches go on with it; what they apply meanwhile the merge does not mind.
                    let index = Arc::clone(&o.index);
                    if let Some(open) = &mut open {
                        **open = Some(o);
                    }
                    drop(open);
                    let done = part.merged(&index, key, of, horizon, name).await;
                    if let (Err(Unmerged::Unwritten(_)), Some(slot)) = (&done, &slot) {
                        // Nobody else has what it searches now, and the set never will.
                        let mut open = slot.open.lock().await;
                        if open.as_ref().is_some_and(|o| Arc::ptr_eq(&o.index, &index)) {
                            *open = None;
                        }
                    }
                    return done.map_err(Unmerged::into);
                }
                drop(open);
                let (_files, index) = part.node.load(&set, key, &meaning).await?;
                let done = part.merged(&index, key, of, horizon, name).await;
                done.map_err(Unmerged::into)
            }
            .boxed()
        })
    }

    async fn merged(
        self: &Arc<Self>,
        index: &SearchIndex,
        key: IndexKey,
        of: Range<usize>,
        horizon: u64,
        name: u128,
    ) -> std::result::Result<Done, Unmerged> {
        let node = &self.node;
        let sources = index.sources(&node.cache, &*node.keys, of).await;
        let merged = sources.and_then(|sources| index.merge(sources, horizon));
        merged.map_err(Unmerged::AsItWas)?;
        let gone = || IndexError::Stale("what was merged is gone");
        self.pack(
            name,
            |pack| index.add_merged(pack)?.ok_or_else(gone),
            |m: &Merge| vec![m.merged],
            move |set, merge| set.merge(key, merge),
        )
        .map_err(Unmerged::Unwritten)
    }

    /// Writes the pack `name`, which `edit` has the set name.
    fn pack<T: Send + Sync + 'static>(
        self: &Arc<Self>,
        name: u128,
        write: impl FnOnce(&mut PackWriter<'_>) -> Result<T>,
        segments: impl FnOnce(&T) -> Vec<Segment>,
        edit: impl Fn(&mut IndexSet, &T) -> pscale_sst::Result<()> + Send + Sync + 'static,
    ) -> Result<Done> {
        let node = &self.node;
        let name = PackRef {
            bucket: self.bucket,
            id: name,
        };
        let mut pack =
            PackWriter::new(name, &*node.keys, Vec::new()).with_whole_max(node.settings.whole_max);
        let wrote = write(&mut pack)?;
        let pack = pack.finish().map(|pack| {
            let placed: Vec<_> = segments(&wrote).iter().map(|s| s.at).collect();
            keep(&node.cache, &pack, &placed);
            (name.id, pack.object)
        });
        Ok(Done {
            packs: pack.into_iter().collect(),
            change: Some(Edit::of(self, move |set, _| edit(set, &wrote))),
            snapshot: false,
        })
    }

    /// Whether `index` is as it should be, or has to be built. None if that is not to be seen now.
    fn needs_build(
        &self,
        plans: &Plans,
        key: IndexKey,
        index: Option<&Index>,
        about: &Arc<[u8]>,
    ) -> Option<bool> {
        let Some(index) = index else {
            return Some(true);
        };
        if index.about != *about {
            return Some(true);
        }
        Some(match index.state {
            State::Invalid => true,
            State::Building => {
                let building = plans.builds.get(&key);
                let same =
                    |b: &Building| (b.from(), b.written) == (index.built_from, index.built.len());
                index.behind || !building.is_some_and(same)
            }
            State::Ready => index.behind && !self.is_live(key)?,
        })
    }

    fn plan(self: &Arc<Self>, turn: Turn<'_>) -> Option<Box<dyn Job>> {
        // Builds given up end a transaction, which is not to happen under the lock on the plans.
        let mut gone = Vec::new();
        let mut plans = lock(&self.plans);
        if plans.fence != Some(turn.fence) {
            // Whoever leads next reads its own snapshot.
            gone.extend(std::mem::take(&mut plans.builds).into_values());
            plans.fence = Some(turn.fence);
        }
        plans.turn = None;
        let rows = turn.rows?;
        let (at, seq) = turn.now.map_or((0, 0), |m| (m.freeze_index, m.seq));
        let set = match turn.now.and_then(|m| m.search.as_ref()) {
            Some(search) => match self.node.decode(self.bucket, search) {
                Ok(set) => set,
                // This counts as work that failed, so that later tries come ever later.
                Err(_) => return Some(task(0, |_| async { None }.boxed())),
            },
            None => IndexSet::new(self.bucket, at),
        };
        let set = Arc::new(set);
        let wanted = plans.handed.wanted(turn.fence.term, &set);
        // What failed for one definition may do for the next.
        let old = std::mem::replace(&mut plans.wanted, wanted.clone());
        let same = |key: &IndexKey| old.get(key) == wanted.get(key);
        plans.failed.retain(|(key, _), _| same(key));
        self.forget_meanings(&wanted);
        plans.left = true;
        let due = self
            .tend_at(&plans)
            .is_some_and(|due| due <= turn.at || seq != plans.tended.1);
        // Never twice in a row: it can take longer than until it is due again.
        let tended = std::mem::take(&mut plans.just_tended);
        if due && !tended {
            plans.tended = (turn.at, seq);
            plans.just_tended = true;
            let (part, now) = (Arc::clone(self), turn.at);
            return Some(task(0, move |_| {
                async move {
                    part.tend(&set, now).await;
                    Some(nothing())
                }
                .boxed()
            }));
        }

        let done = |i: &Index| i.state == State::Ready && !i.behind;
        plans.failed.retain(|(key, work), _| {
            wanted.contains_key(key) && (*work == Work::Merge || !set.get(*key).is_some_and(done))
        });
        plans.merged.retain(|key, _| wanted.contains_key(key));
        let drops = set.indexes().keys().filter(|k| !wanted.contains_key(k));
        let drops: Vec<IndexKey> = drops.copied().collect();
        let goes_on = |k: &IndexKey| set.get(*k).is_some_and(|i| i.state == State::Building);
        gone.extend(plans.builds.extract_if(.., |k, _| !goes_on(k)).map(|b| b.1));
        let mut all = true;
        let mut begin = None;
        for (&key, about) in &wanted {
            let Some(of) = self.meaning(key, about) else {
                continue;
            };
            match self.needs_build(&plans, key, set.get(key), about) {
                Some(true) => {
                    all = false;
                    gone.extend(plans.builds.remove(&key));
                    if begin.is_none() && !plans.waits(key, Work::Build, turn.at) {
                        begin = Some(Begin {
                            key,
                            about: Arc::clone(about),
                            of,
                        });
                    }
                }
                Some(false) => {}
                None => all = false,
            }
        }
        let begin = begin.filter(|_| plans.builds.len() < BUILDS);
        // Before there is a manifest or a set, only what is to begin makes one.
        let lags = turn.now.is_some_and(|m| m.search.is_some()) && set.position() != at;
        if begin.is_some() || !drops.is_empty() || lags {
            return Some(self.edit(drops, begin, Arc::clone(rows), turn.at));
        }
        let job = self.segments(&mut plans, &set, turn);
        // Those that wait say when.
        plans.left = job.is_some() || !all;
        job
    }

    /// Work that writes a segment.
    fn segments(
        self: &Arc<Self>,
        plans: &mut Plans,
        set: &Arc<IndexSet>,
        turn: Turn<'_>,
    ) -> Option<Box<dyn Job>> {
        let through = turn.now.map_or(0, |m| m.folded_through);
        // As for the rows: no snapshot below is open, or will be.
        let horizon = turn.oldest.map_or(through, |t| t.as_u64().min(through));
        let settings = &self.node.settings;
        let pages = settings.pages.map_or(0, |p| p.bytes);
        let memory = settings.memory.saturating_sub(pages) as u64;
        for (&key, index) in set.indexes() {
            if index.state != State::Ready {
                continue;
            }
            let Some(meaning) = self.meaning(key, &index.about) else {
                continue;
            };
            let here = (set.position(), index.segments.len());
            let again = plans.merged.get(&key) == Some(&here);
            if !again && !plans.waits(key, Work::Merge, turn.at) {
                let sizes = index.segments.iter().map(|s| (s.at.region.plain(), s.heap));
                let sizes: Vec<_> = sizes.collect();
                if let Some(of) = choose(&sizes, settings.fanout, settings.largest, memory) {
                    let set = Arc::clone(set);
                    plans.merged.insert(key, here);
                    return Some(self.merge(key, meaning, set, of, horizon, turn.at));
                }
            }
            if index.behind && !plans.waits(key, Work::Build, turn.at) {
                return Some(self.catch_up(key, Arc::clone(set), turn.at));
            }
        }
        // The one that had the fewest turns.
        let next = plans.builds.iter().map(|(key, b)| (b.turns, *key)).min();
        let (_, key) = next?;
        let building = plans.builds.remove(&key)?;
        let index = set.get(key)?;
        let of = self.meaning(key, &index.about)?;
        plans.turn = Some(key);
        Some(self.build(key, index.build, of, building, turn.at))
    }
}

/// The part, as its folder has it.
pub(super) struct Folded(pub(super) Arc<Part>);

impl Indexes for Folded {
    fn seal<'a>(
        &'a self,
        now: &'a Manifest,
        part: &'a Arc<pscale_bucket::Frozen>,
        name: u128,
    ) -> BoxFuture<'a, Sealed> {
        self.0.seal(now, part, name).boxed()
    }

    fn job(&self, turn: Turn<'_>) -> Option<Box<dyn Job>> {
        self.0.plan(turn)
    }

    fn rest(&self) {
        self.0.rest();
    }

    fn next(&self) -> Option<Timestamp> {
        let plans = lock(&self.0.plans);
        // Other definitions are looked at once, whatever failed before.
        if plans.handed.new {
            return Some(Timestamp::ZERO);
        }
        // A build that failed is tried again; others go at once. A merge can wait for the next
        // commit: a database that nobody uses is not to wake for it.
        let builds = plans
            .failed
            .iter()
            .filter(|((_, work), _)| *work == Work::Build);
        let failed = builds.filter_map(|(_, f)| f.next()).min();
        let left = plans.left.then(|| failed.unwrap_or(Timestamp::ZERO));
        let tend = self.0.tend_at(&plans);
        [left, failed, tend].into_iter().flatten().min()
    }
}
