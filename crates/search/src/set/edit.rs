//! The edits of an [`IndexSet`].

use std::collections::BTreeMap;

use pscale_sst::bound::Bound;
use pscale_sst::{Error, Result};

use super::{Index, IndexKey, IndexSet, MAX_BYTES, MAX_SEGMENTS, Segment, State};
use crate::pack::PackRef;

/// What an index sealed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Seal {
    /// The index's [`Index::build`].
    pub build: u64,
    /// The log its commits are from: the set's [`IndexSet::log`].
    pub log: u64,
    /// The log position it went on from: the index's [`Index::reached`] when it was opened or
    /// last sealed. A seal that begins elsewhere would leave a gap.
    pub from: u64,
    /// The log position it reaches: every commit up to there that `from` lacks is in it.
    pub to: u64,
    /// The segments it wrote, oldest first: none if no commit changed it, several if it caught
    /// up over several folds.
    pub segments: Vec<Segment>,
    /// The horizon they were sealed under.
    pub horizon: u64,
}

/// Why a fold left out a seal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// The index is not there any more.
    Dropped,
    /// The index is invalid.
    Invalid,
    /// It is of another build or log, or not from where the index is to where the fold ends. The index
    /// is behind.
    Stale,
    /// The index, or the set, has as many segments as it may. The index is behind until some
    /// are merged.
    Full,
}

/// A seal that a fold left out. Its segments are garbage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refused {
    /// The index.
    pub index: IndexKey,
    /// Why.
    pub why: Why,
}

/// The keys of an index that go to one side of a split.
pub type Bounds = (Option<Bound>, Option<Bound>);

/// Bytes that a segment with a pack of its own, and an index but for its bounds and segments,
/// encode to at most.
const SEGMENT_BYTES: usize = 60;
const INDEX_BYTES: usize = 80;
/// What a set without indexes encodes to at most.
const SET_BYTES: usize = 80;
/// What indexes and segments may bring the set to: half of what it may encode to. The rest is
/// for the bounds that splits add.
const BUDGET: usize = MAX_BYTES / 2;

impl Index {
    fn attach(&mut self, seal: Seal) {
        self.segments.extend(seal.segments);
        self.horizon = self.horizon.max(seal.horizon);
        self.reached = seal.to;
        self.behind = false;
    }

    /// Whether `seal` is of this build and holds just the commits of `log` that it lacks up to
    /// `position`.
    fn follows(&self, seal: &Seal, log: u64, position: u64) -> bool {
        (seal.build, seal.log, seal.from, seal.to) == (self.build, log, self.reached, position)
    }

    /// The bytes it takes at most.
    fn weight(&self) -> usize {
        let bound = |b: &Bound| 16 + b.id.len() + b.rest.as_ref().map_or(0, |s| s.bytes.len());
        let bounds: usize = self.start.iter().chain(&self.end).map(bound).sum();
        INDEX_BYTES + bounds + self.segments.len() * SEGMENT_BYTES
    }
}

impl IndexSet {
    fn index(&mut self, key: IndexKey) -> Result<&mut Index> {
        let index = self.indexes.get_mut(&key);
        index.ok_or(Error::Stale("the search index is gone"))
    }

    /// The bytes it encodes to at most.
    pub fn weight(&self) -> usize {
        SET_BYTES + self.indexes.values().map(Index::weight).sum::<usize>()
    }

    /// Refuses `more` segments for `index` when it or the set would have too many.
    fn has_room(&self, index: &Index, more: usize) -> Result<()> {
        let fits = index.segments.len() + more <= MAX_SEGMENTS
            && (more == 0 || self.weight() + more * SEGMENT_BYTES <= BUDGET);
        if fits {
            Ok(())
        } else {
            Err(Error::TooLarge("the segments of the search indexes"))
        }
    }

    /// A build that begins now.
    fn begin(&mut self, definition: u32, built_from: u64, reached: u64) -> Result<Index> {
        if reached > self.position {
            return Err(Error::Internal("a search index past the last fold"));
        }
        self.builds += 1;
        Ok(Index {
            build: self.builds,
            definition,
            start: None,
            end: None,
            state: State::Building,
            // Folds that went by since the position was chosen are missing in it.
            behind: reached < self.position,
            built_from,
            horizon: built_from,
            reached,
            segments: Vec::new(),
        })
    }

    /// Adds an index that takes the commits after the log position `reached`, while the rows
    /// that a reader at `built_from` sees are written to segments of their own. Gives its
    /// [`Index::build`].
    pub fn create(
        &mut self,
        key: IndexKey,
        definition: u32,
        built_from: u64,
        reached: u64,
    ) -> Result<u64> {
        if self.indexes.contains_key(&key) {
            return Err(Error::Stale("the search index is there already"));
        }
        if self.weight() + INDEX_BYTES > BUDGET {
            return Err(Error::TooLarge("the search indexes of a bucket"));
        }
        let index = self.begin(definition, built_from, reached)?;
        let build = index.build;
        self.indexes.insert(key, index);
        Ok(build)
    }

    /// Removes an index. Whether it was there.
    pub fn remove(&mut self, key: IndexKey) -> bool {
        self.indexes.remove(&key).is_some()
    }

    /// The fold that ends at the log position `position`, with what the indexes sealed for it.
    /// One without a seal here is behind from now on. It fails only when a later fold is there,
    /// never for an index's sake.
    pub fn fold(
        &mut self,
        position: u64,
        mut seals: BTreeMap<IndexKey, Seal>,
    ) -> Result<Vec<Refused>> {
        if position <= self.position {
            return Err(Error::Stale("a later fold is there"));
        }
        let log = self.log;
        let mut spare = BUDGET.saturating_sub(self.weight());
        let mut refused = Vec::new();
        for (&key, index) in &mut self.indexes {
            let seal = seals.remove(&key);
            if index.state == State::Invalid {
                refused.extend(seal.map(|_| (key, Why::Invalid)));
                continue;
            }
            index.behind = true;
            let Some(seal) = seal else {
                continue;
            };
            let more = seal.segments.len();
            if !index.follows(&seal, log, position) {
                refused.push((key, Why::Stale));
            } else if index.segments.len() + more > MAX_SEGMENTS || more * SEGMENT_BYTES > spare {
                refused.push((key, Why::Full));
            } else {
                spare -= more * SEGMENT_BYTES;
                index.attach(seal);
            }
        }
        refused.extend(seals.into_keys().map(|key| (key, Why::Dropped)));
        self.position = position;
        let refused = refused.into_iter();
        Ok(refused.map(|(index, why)| Refused { index, why }).collect())
    }

    /// An index that was behind sealed everything up to the last fold.
    pub fn catch_up(&mut self, key: IndexKey, seal: Seal) -> Result<()> {
        let (log, position) = (self.log, self.position);
        let index = self.index(key)?;
        if index.state == State::Invalid || !index.behind || !index.follows(&seal, log, position) {
            return Err(Error::Stale("the search index did not wait for this seal"));
        }
        self.has_room(&self.indexes[&key], seal.segments.len())?;
        self.index(key)?.attach(seal);
        Ok(())
    }

    /// `merged`, written under `horizon`, takes the place of `sources`, segments that follow one
    /// another.
    pub fn merge(
        &mut self,
        key: IndexKey,
        sources: &[(PackRef, u64)],
        merged: Segment,
        horizon: u64,
    ) -> Result<()> {
        if sources.is_empty() {
            return Err(Error::Internal("a merge of no search segments"));
        }
        let index = self.index(key)?;
        let mut runs = index.segments.windows(sources.len());
        let first = runs
            .position(|run| run.iter().map(Segment::id).eq(sources.iter().copied()))
            .ok_or(Error::Stale("the merged search segments are gone"))?;
        index
            .segments
            .splice(first..first + sources.len(), [merged]);
        index.horizon = index.horizon.max(horizon);
        Ok(())
    }

    /// The rows that were there before the build `build` of an index are in `segments`, which
    /// come before all others.
    pub fn complete(&mut self, key: IndexKey, build: u64, segments: Vec<Segment>) -> Result<()> {
        let index = self.index(key)?;
        if index.state != State::Building || index.build != build {
            return Err(Error::Stale("the search index is not being built"));
        }
        self.has_room(&self.indexes[&key], segments.len())?;
        let index = self.index(key)?;
        index.segments.splice(0..0, segments);
        index.state = State::Ready;
        Ok(())
    }

    /// Gives up an index's segments: it must be built anew.
    pub fn invalidate(&mut self, key: IndexKey) -> Result<()> {
        let index = self.index(key)?;
        index.segments.clear();
        index.behind = false;
        index.state = State::Invalid;
        Ok(())
    }

    /// Starts an index anew, as [`IndexSet::create`] does, for the keys it is for.
    pub fn rebuild(
        &mut self,
        key: IndexKey,
        definition: u32,
        built_from: u64,
        reached: u64,
    ) -> Result<u64> {
        self.index(key)?;
        let anew = self.begin(definition, built_from, reached)?;
        let index = self.index(key)?;
        *index = Index {
            start: index.start.take(),
            end: index.end.take(),
            ..anew
        };
        Ok(index.build)
    }

    /// The bucket went to a group with a log of its own, after a fold of all its commits: the
    /// new log goes on from `position`. The commits that an index lacks are in no log any more,
    /// so one that is behind becomes invalid. What was sealed from the old log is refused.
    pub fn change_log(&mut self, position: u64) {
        for index in self.indexes.values_mut() {
            if index.behind {
                index.segments.clear();
                index.behind = false;
                index.state = State::Invalid;
            }
            index.reached = position;
        }
        self.position = position;
        self.log += 1;
    }

    /// The set of the bucket `child`, which takes over some of this one's keys after a fold at
    /// the last position: the indexes in `bounds`, for the keys it says. Their segments are
    /// this bucket's until a merge. Refused when the bounds are too many bytes for one set.
    pub fn split(&self, child: u64, mut bounds: BTreeMap<IndexKey, Bounds>) -> Result<IndexSet> {
        let mut set = IndexSet::new(child, self.position);
        (set.log, set.builds) = (self.log, self.builds);
        for (&key, index) in &self.indexes {
            let Some((start, end)) = bounds.remove(&key) else {
                continue;
            };
            let index = Index {
                start,
                end,
                ..index.clone()
            };
            set.indexes.insert(key, index);
        }
        if !bounds.is_empty() {
            return Err(Error::Stale("the search index is gone"));
        }
        if set.weight() > MAX_BYTES {
            return Err(Error::TooLarge("the bounds of the search indexes"));
        }
        Ok(set)
    }
}
