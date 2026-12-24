//! [`IndexSet`]: what a bucket's search indexes consist of. The bucket's manifest will carry it,
//! so it changes with the files of the rows, by one compare-and-swap.
//!
//! Every edit either applies whole or leaves the set as it was. None of them reads a segment.

mod edit;
mod encode;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use pscale_sst::bound::Bound;

pub use edit::{Merge, Refused, Seal, Why};
pub use encode::MAX_BYTES;

use crate::pack::{PackRef, Placed};

/// The most segments an index has: past them a fold leaves it behind rather than wait for a merge.
pub const MAX_SEGMENTS: usize = 64;

/// An index: its database, then its id there.
pub type IndexKey = (u64, u64);

/// A sealed segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment {
    /// Where it is.
    pub at: Placed,
    /// Bytes of heap that an index takes for it while it is open, beside its files.
    pub heap: u64,
}

impl Segment {
    /// What tells it from every other segment.
    pub fn id(&self) -> (PackRef, u64) {
        (self.at.pack, self.at.region.offset)
    }
}

/// How far an index is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// The rows that were there before it are still being indexed.
    Building,
    /// It holds every row.
    Ready,
    /// It is of no use until it is built anew.
    Invalid,
}

/// Why a search cannot use an index and has to scan the rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unusable {
    /// It is being built.
    Building,
    /// It lacks commits.
    Behind,
    /// It has to be built anew.
    Invalid,
    /// It no longer has the versions that the snapshot sees.
    TooOld,
}

/// One bucket's part of an index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Index {
    /// Tells this build of the index from every other in the bucket: what was made for another
    /// is refused.
    pub build: u64,
    /// What it indexes and how, which its segments were written by. This crate does not read it: other
    /// bytes are another definition ([`Meanings`](crate::service::Meanings)).
    pub about: Arc<[u8]>,
    /// The first key it is for, if the bucket holds only some of the table's.
    pub start: Option<Bound>,
    /// The key after its last.
    pub end: Option<Bound>,
    /// How far it is.
    pub state: State,
    /// It lacks the commits between [`Index::reached`] and the last fold.
    pub behind: bool,
    /// The snapshot its first rows were read at. It has no version from before, however often
    /// the log is replayed.
    pub built_from: u64,
    /// Snapshots below this do not find all they see.
    pub horizon: u64,
    /// The log position its segments reach: it goes on from the commits after it.
    pub reached: u64,
    /// Its segments, in the order their versions were committed.
    pub segments: Vec<Segment>,
    /// While it is being built, what was written of the rows from before it. Here so that nobody deletes
    /// it: an instance takes these with the last of them ([`IndexSet::complete`]).
    pub built: Vec<Segment>,
}

impl Index {
    /// Every segment that is not garbage.
    fn named(&self) -> impl Iterator<Item = &Segment> {
        self.segments.iter().chain(&self.built)
    }

    /// Whether a search at the snapshot `ts` may use it.
    pub fn usable(&self, ts: u64) -> Result<(), Unusable> {
        match self.state {
            State::Invalid => Err(Unusable::Invalid),
            State::Building => Err(Unusable::Building),
            State::Ready if self.behind => Err(Unusable::Behind),
            State::Ready if ts < self.horizon => Err(Unusable::TooOld),
            State::Ready => Ok(()),
        }
    }
}

/// The search indexes of one bucket.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IndexSet {
    pub(crate) bucket: u64,
    pub(crate) position: u64,
    /// How often the bucket went to another log: positions of different logs do not compare.
    pub(crate) log: u64,
    /// What makes positions of different logs compare: see [`IndexSet::shift`].
    pub(crate) shift: u64,
    /// The builds started so far, those of dropped indexes included.
    pub(crate) builds: u64,
    pub(crate) indexes: BTreeMap<IndexKey, Index>,
}

impl IndexSet {
    /// A bucket without indexes, whose last fold ended at the log position `position`.
    pub fn new(bucket: u64, position: u64) -> Self {
        IndexSet {
            bucket,
            position,
            log: 0,
            shift: 0,
            builds: 0,
            indexes: BTreeMap::new(),
        }
    }

    /// The bucket.
    pub fn bucket(&self) -> u64 {
        self.bucket
    }

    /// The log position of the last fold.
    pub fn position(&self) -> u64 {
        self.position
    }

    /// Tells the log that the position is in from those the bucket was in before.
    pub fn log(&self) -> u64 {
        self.log
    }

    /// With this added, modulo 2^64, a position of this log is no lower than any of the logs
    /// before. Segments keep the position they reach that way.
    pub fn shift(&self) -> u64 {
        self.shift
    }

    /// The indexes, by database and id.
    pub fn indexes(&self) -> &BTreeMap<IndexKey, Index> {
        &self.indexes
    }

    /// One index.
    pub fn get(&self, key: IndexKey) -> Option<&Index> {
        self.indexes.get(&key)
    }

    /// Every pack a segment is in: one that no set names is garbage.
    pub fn packs(&self) -> BTreeSet<PackRef> {
        let all = |i| Index::named(i);
        let segments = self.indexes.values().flat_map(all);
        segments.map(|s| s.at.pack).collect()
    }
}
