//! What writes to the store and edits the set, in steps that a crash, another leader or a revoke
//! can come between: first a pack is made, then it is put, then the set is edited.

use std::collections::BTreeMap;
use std::sync::Arc;

use pscale_blob::block_on;
use pscale_search::index::Build;
use pscale_search::set::{IndexKey, Merge, Segment};
use pscale_search::{IndexError, Pack, PackRef, PackWriter, Refused, Seal, State};
use pscale_sst::bound::{Bound, Role};

use crate::rows::{change, define, key};
use crate::world::{Bucket, Entry, INDEXES, KEYS, World};

/// What an implementation could get wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// The set names a pack before the store has it.
    EditsFirst,
    /// A merge goes after what was sealed since.
    MergeLast,
    /// A split gives a child all keys.
    ChildWithoutRange,
    /// The set does not hear of a horizon.
    HorizonLost,
    /// A build misses what changed among its rows.
    BuildForgetsChanges,
    /// Another pack goes under a name that was used.
    NameTwice,
    /// A seal does not bring the merge it was written over.
    SealWithoutMerge,
    /// An index that missed a commit takes the next.
    AppliesWhileBehind,
}

pub enum Edit {
    Fold(u64, BTreeMap<IndexKey, Seal>),
    CatchUp(usize, Seal),
    Merge(usize, Merge),
    Complete(usize, u64, Vec<Segment>),
}

/// Something under way.
pub struct Work {
    /// The instance.
    pub by: usize,
    bucket: u64,
    /// The version of the set it was made for.
    base: u64,
    /// And of its log.
    log: u64,
    packs: Vec<Pack>,
    edit: Edit,
}

impl World {
    fn name(&mut self, b: u64) -> PackRef {
        if self.planted != Some(Fault::NameTwice) || self.packs == 0 || !self.rng.one_in(3) {
            self.packs += 1;
        }
        PackRef::new(b, 99, 1, self.packs)
    }

    fn work(&mut self, by: usize, bucket: u64, packs: impl IntoIterator<Item = Pack>, edit: Edit) {
        let packs: Vec<Pack> = packs.into_iter().collect();
        for pack in &packs {
            self.written.insert(pack.name, pack.object.clone());
        }
        let Bucket { version, set, .. } = &self.buckets[&bucket];
        let (base, log) = (*version, set.log());
        self.work.push(Work {
            by,
            bucket,
            base,
            log,
            packs,
            edit,
        });
    }

    /// Above which segments are read by page.
    pub fn whole_max(&self) -> u64 {
        if self.wide { 64 << 10 } else { u64::MAX }
    }

    fn horizon(&mut self) -> u64 {
        self.ts - (2 + self.rng.next(6)).min(self.ts)
    }

    /// Seals one index up to `position` into `pack`, unless it cannot.
    fn seal(
        &self,
        b: u64,
        i: usize,
        n: usize,
        to: (u64, u64),
        pack: &mut PackWriter<'_>,
    ) -> Result<Seal, IndexError> {
        let slot = &self.instances[i].slots[&(b, n)];
        slot.index.seal(to.0, to.1)?;
        let mut seal = slot.index.add_to(pack, to.0)?;
        if self.planted == Some(Fault::SealWithoutMerge) {
            seal.merge = None;
        }
        if self.planted == Some(Fault::HorizonLost) {
            seal.horizon = 0;
            if let Some(merge) = &mut seal.merge {
                merge.horizon = 0;
            }
        }
        Ok(seal)
    }

    fn sealed(
        &mut self,
        b: u64,
        i: usize,
        n: usize,
        horizon: u64,
        seal: Result<Seal, IndexError>,
    ) -> Option<Seal> {
        match seal {
            Ok(seal) => {
                let slot = self.instances[i].slots.get_mut(&(b, n)).unwrap();
                slot.horizon = slot.horizon.max(horizon);
                Some(seal)
            }
            Err(e) => {
                assert!(self.excused(i, n), "instance {i} seals index {n}: {e:?}");
                self.instances[i].slots.remove(&(b, n));
                None
            }
        }
    }

    /// An instance that leads the bucket, or thinks so, seals what was committed.
    pub fn fold(&mut self, b: u64, i: usize) {
        let log = &mut self.buckets.get_mut(&b).unwrap().log;
        if !matches!(log.last(), Some(Entry::Freeze)) {
            log.push(Entry::Freeze);
        }
        let position = log.len() as u64;
        if position <= self.buckets[&b].set.position() {
            return;
        }
        let (horizon, name) = (self.horizon(), self.name(b));
        let (keys, whole_max) = (Arc::clone(&self.keys), self.whole_max());
        let mut pack = PackWriter::new(name, &*keys, Vec::new()).with_whole_max(whole_max);
        let mut seals = BTreeMap::new();
        for (n, index) in INDEXES.into_iter().enumerate() {
            self.follow(b, i, n);
            if self.pump(b, i, n, usize::MAX) {
                let seal = self.seal(b, i, n, (position, horizon), &mut pack);
                if let Some(seal) = self.sealed(b, i, n, horizon, seal) {
                    seals.insert(index, seal);
                }
            }
        }
        self.work(i, b, pack.finish(), Edit::Fold(position, seals));
    }

    /// An instance seals what the set lacks of an index that is behind.
    pub fn mend(&mut self, b: u64, i: usize, n: usize) {
        let set = &self.buckets[&b].set;
        let position = set.position();
        let behind = set.get(INDEXES[n]).is_some_and(|x| x.behind);
        if !behind || !self.pump(b, i, n, usize::MAX) {
            return;
        }
        let (horizon, name) = (self.horizon(), self.name(b));
        let (keys, whole_max) = (Arc::clone(&self.keys), self.whole_max());
        let mut pack = PackWriter::new(name, &*keys, Vec::new()).with_whole_max(whole_max);
        let seal = self.seal(b, i, n, (position, horizon), &mut pack);
        if let Some(seal) = self.sealed(b, i, n, horizon, seal) {
            self.work(i, b, pack.finish(), Edit::CatchUp(n, seal));
        }
    }

    /// An instance merges some segments of an index, or all.
    pub fn merge(&mut self, b: u64, i: usize, n: usize, all: bool) {
        let (horizon, name) = (self.horizon(), self.name(b));
        let first = self.rng.next(4) as usize;
        let len = 1 + self.rng.next(4) as usize;
        let Some(slot) = self.instances[i].slots.get_mut(&(b, n)) else {
            return;
        };
        let count = slot.index.segments(horizon).map_or(0, |s| s.len());
        let run = if all {
            0..count
        } else {
            first.min(count)..(first + len).min(count)
        };
        if run.is_empty() {
            return;
        }
        let (keys, whole_max) = (Arc::clone(&self.keys), self.whole_max());
        let mut pack = PackWriter::new(name, &*keys, Vec::new()).with_whole_max(whole_max);
        let cache = &self.instances[i].cache;
        let slot = &self.instances[i].slots[&(b, n)];
        let sources = slot.index.sources(cache, &*keys, run);
        let sources = block_on(&self.time, sources);
        let merged = match sources.and_then(|of| slot.index.merge(of, horizon)) {
            // One from before that the set does not have yet goes again.
            Ok(()) | Err(IndexError::Stale(_)) => slot.index.add_merged(&mut pack),
            Err(e) => Err(e),
        };
        match merged {
            Ok(Some(mut merged)) => {
                let slot = self.instances[i].slots.get_mut(&(b, n)).unwrap();
                slot.horizon = slot.horizon.max(horizon);
                if self.planted == Some(Fault::HorizonLost) {
                    merged.horizon = 0;
                }
                self.work(i, b, pack.finish(), Edit::Merge(n, merged));
            }
            Ok(None) => panic!("a merge is gone"),
            Err(e) => assert!(self.excused(i, n), "instance {i} merges index {n}: {e:?}"),
        }
    }

    /// An index is built anew by an instance, while commits go on.
    pub fn build(&mut self, b: u64, i: usize, n: usize) {
        let before = self.ts;
        let bucket = self.buckets.get_mut(&b).unwrap();
        let position = bucket.set.position();
        let build = bucket
            .set
            .rebuild(INDEXES[n], b"1", before, position)
            .unwrap();
        bucket.version += 1;
        let rows = self.rows_at(n, before, &self.buckets[&b].keys);
        let mut by_commit: BTreeMap<u64, Vec<_>> = BTreeMap::new();
        for (k, (ts, row)) in rows {
            by_commit.entry(ts).or_default().push((k, Some(row)));
        }
        let mut by_commit: Vec<_> = by_commit.into_iter().collect();
        let (mut packs, mut segments) = (Vec::new(), Vec::new());
        let keys = Arc::clone(&self.keys);
        let room = self.room(i, n);
        let built = (|| {
            let mut build = Build::new(&room, &define(self.wide), None)?;
            while !by_commit.is_empty() {
                for _ in 0..=self.rng.next(20) {
                    if by_commit.is_empty() {
                        break;
                    }
                    let any = self.rng.next(by_commit.len() as u64) as usize;
                    let (ts, rows) = by_commit.swap_remove(any);
                    build.add(ts, rows.iter().map(change).collect())?;
                }
                let mut pack = PackWriter::new(self.name(b), &*keys, Vec::new());
                pack = pack.with_whole_max(self.whole_max());
                segments.extend(build.write(&mut pack)?);
                packs.extend(pack.finish());
            }
            Ok::<_, IndexError>(())
        })();
        match built {
            Ok(()) => self.work(i, b, packs, Edit::Complete(n, build, segments)),
            Err(e) => assert!(self.excused(i, n), "instance {i} builds index {n}: {e:?}"),
        }
    }

    /// The next step of something under way, or of all of it. What it cannot do, someone does
    /// again later.
    pub fn advance(&mut self, at: usize) -> Result<(), String> {
        let mut work = self.work.swap_remove(at);
        let early = self.planted == Some(Fault::EditsFirst);
        if !early && let Some(pack) = work.packs.pop() {
            let blob = self.instances[work.by].cache.blob().clone();
            let put = block_on(&self.time, pack.put(&blob));
            if put.is_err() {
                assert!(self.faulty, "{put:?}");
                // The same bytes again, or all of it anew.
                work.packs.push(pack);
                if self.rng.one_in(2) {
                    return Ok(());
                }
            }
            self.work.push(work);
            return Ok(());
        }
        let (b, i) = (work.bucket, work.by);
        // Whoever finds that the set went on may try the same with the newer one, which takes it
        // only if it still fits. The bucket's record refuses the writer of an earlier log.
        let again = self.rng.one_in(2);
        let bucket = self.buckets.get_mut(&b);
        let fits = |x: &&mut Bucket| x.version == work.base || again && x.set.log() == work.log;
        let Some(bucket) = bucket.filter(fits) else {
            return Ok(());
        };
        let before = bucket.set.packs();
        let set = &mut bucket.set;
        let refused = match work.edit {
            Edit::Fold(position, seals) => set.fold(position, seals).map(drop),
            Edit::CatchUp(n, seal) => set.catch_up(INDEXES[n], seal),
            Edit::Merge(n, m) => {
                let merged = set.merge(INDEXES[n], &m);
                if self.planted == Some(Fault::MergeLast) && merged.is_ok() {
                    misplace(set, n, m.merged);
                }
                merged
            }
            Edit::Complete(n, build, segments) => set.complete(INDEXES[n], build, segments),
        };
        if refused.is_ok() {
            bucket.version += 1;
        }
        let now = format!(
            "{refused:?} by {i}: {:?}",
            bucket.set.indexes().values().map(brief).collect::<Vec<_>>()
        );
        self.trace(|| now);
        let bucket = &self.buckets[&b];
        for pack in bucket.set.packs().difference(&before) {
            if self.store.peek(&pack.key()) != self.written.get(pack).cloned() {
                return Err(format!(
                    "the set names {pack:?}, which is not what was written"
                ));
            }
        }
        // It may crash before it hears of it.
        if !self.rng.one_in(4) {
            for n in 0..INDEXES.len() {
                self.follow(b, i, n);
            }
        }
        Ok(())
    }

    /// Two buckets take over one's keys.
    pub fn split(&mut self, b: u64) {
        let bucket = &self.buckets[&b];
        let keys = bucket.keys.clone();
        if keys.end - keys.start < 4 {
            return;
        }
        let middle = keys.start + 1 + self.rng.next(keys.end - keys.start - 1);
        let mut children = Vec::new();
        for (child, keys) in [(b * 2, keys.start..middle), (b * 2 + 1, middle..keys.end)] {
            let bound = |at, role| Bound::seal(&key(at), role, &*self.keys).unwrap();
            let start = (keys.start > 0).then(|| bound(keys.start, Role::SearchStart));
            let end = (keys.end < KEYS).then(|| bound(keys.end, Role::SearchEnd));
            let bounds = match self.planted {
                Some(Fault::ChildWithoutRange) => (None, None),
                _ => (start, end),
            };
            let bounds = INDEXES.into_iter().map(|k| (k, bounds.clone())).collect();
            let child_of = Bucket {
                log: bucket.log.clone(),
                set: bucket.set.split(child, bounds).unwrap(),
                version: 0,
                keys,
                before: bucket.before,
            };
            children.push((child, child_of));
        }
        self.leave(b);
        self.buckets.remove(&b);
        self.buckets.extend(children);
    }

    /// The bucket goes to another log, once everything in this one is folded: by `i`, if need be.
    pub fn change_log(&mut self, b: u64, i: usize) -> Result<(), String> {
        let folded = |w: &World| w.buckets[&b].log.len() as u64 == w.buckets[&b].set.position();
        if !folded(self) {
            self.fold(b, i);
            for _ in 0..4 {
                if let Some(last) = self.work.len().checked_sub(1) {
                    self.advance(last)?;
                }
            }
        }
        if !folded(self) {
            return Ok(());
        }
        let (ts, bucket) = (self.ts, self.buckets.get_mut(&b).unwrap());
        bucket.set.change_log(0);
        bucket.version += 1;
        bucket.log.clear();
        bucket.before = ts;
        self.leave(b);
        Ok(())
    }

    fn leave(&mut self, b: u64) {
        for instance in &mut self.instances {
            instance.slots.retain(|(of, _), _| *of != b);
        }
    }

    /// Ends every fault, and has all indexes mended, built or merged until each instance serves
    /// each.
    pub fn settle(&mut self) -> Result<(), String> {
        self.planted = self.planted.filter(|f| *f != Fault::AppliesWhileBehind);
        self.store_faults(pscale_blob::Faults::NONE);
        for n in 0..INDEXES.len() {
            self.revoke(n, false);
        }
        for i in 0..self.instances.len() {
            self.instances[i].squeeze.clear();
        }
        while !self.work.is_empty() {
            self.advance(0)?;
        }
        let buckets: Vec<u64> = self.buckets.keys().copied().collect();
        for b in buckets {
            for (n, key) in INDEXES.into_iter().enumerate() {
                for round in 0.. {
                    assert!(round < 5, "index {n} of bucket {b} does not come back");
                    let index = self.buckets[&b].set.get(key).unwrap();
                    match index.state {
                        State::Ready if !index.behind => break,
                        State::Ready => {
                            // Lost once more if it was revoked when it was open.
                            self.instances[0].slots.remove(&(b, n));
                            self.mend(b, 0, n);
                        }
                        _ => self.build(b, 0, n),
                    }
                    while !self.work.is_empty() {
                        self.advance(0)?;
                    }
                }
            }
            for i in 0..self.instances.len() {
                for n in 0..INDEXES.len() {
                    self.settled(b, i, n)?;
                }
            }
        }
        Ok(())
    }

    fn settled(&mut self, b: u64, i: usize, n: usize) -> Result<(), String> {
        for _ in 0..2 {
            self.follow(b, i, n);
            let open = self.pump(b, i, n, usize::MAX);
            let state = self.instances[i]
                .slots
                .get(&(b, n))
                .map(|s| s.index.state());
            if open && state == Some(Ok(())) {
                let before = self.refused.clone();
                self.search_at(b, i, n, 0)?;
                assert!(self.refused == before, "refused in the end");
                return Ok(());
            }
            // One that was revoked while it was open is opened again.
            assert!(
                matches!(
                    state,
                    None | Some(Err(Refused::Revoked | Refused::Building))
                ),
                "{state:?}"
            );
            self.instances[i].slots.remove(&(b, n));
        }
        Err(format!(
            "index {n} of bucket {b} does not open on instance {i}"
        ))
    }
}

/// What is worth a look in a trace.
fn brief(index: &pscale_search::Index) -> String {
    let ids = index.segments.iter().map(|s| (s.at.pack.id >> 112, s.heap));
    format!(
        "{:?} behind {} built {} from {} reached {} horizon {} {:?}",
        index.state,
        index.behind,
        index.build,
        index.built_from,
        index.reached,
        index.horizon,
        ids.collect::<Vec<_>>()
    )
}

/// Puts the index's segment `last` after all others.
fn misplace(set: &mut pscale_search::IndexSet, n: usize, last: Segment) {
    let index = set.get(INDEXES[n]).unwrap().clone();
    if index.state != State::Ready || index.behind || index.start.is_some() || index.end.is_some() {
        return;
    }
    let mut segments = index.segments;
    segments.retain(|s| *s != last);
    segments.push(last);
    set.remove(INDEXES[n]);
    let build = set
        .create(INDEXES[n], b"1", index.built_from, index.reached)
        .unwrap();
    set.complete(INDEXES[n], build, segments).unwrap();
}
