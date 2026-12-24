//! The search indexes over a bucket's rows, as its folder sees them (decision OQ-78): packs of
//! segments it puts, and changes to a set it does not read. Their crate implements [`Indexes`].
//!
//! No failure of an index holds up a fold: the file of the rows goes into the manifest without the
//! seals, and the set says that the indexes lack the commits, by itself or by its position.

use std::sync::Arc;

use bytes::Bytes;
use futures_util::future::BoxFuture;
use pscale_bucket::{Frozen, Manifest, Search};
use pscale_clock::Timestamp;

/// A set after a change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Set {
    /// The set, encoded.
    pub bytes: Bytes,
    /// The packs it names.
    pub packs: Vec<u128>,
}

/// A change to a bucket's set of indexes.
pub trait Change: Send + Sync {
    /// `now` with the change, in a manifest whose newest fold is that of the freeze at
    /// `freeze_index`; none if there is nothing to change, or it does not fit any more. One past
    /// [`MAX_SET`](pscale_bucket::manifest::MAX_SET) or [`MAX_PACKS`](pscale_bucket::manifest::MAX_PACKS) is not taken. `now` is none if the
    /// bucket never had an index. Asked again if another leader wrote the manifest meanwhile.
    fn apply(&self, now: Option<&Search>, freeze_index: u64) -> Option<Set>;
}

/// What becomes of the indexes with a fold.
#[derive(Clone)]
pub struct Sealed {
    /// The segments with what the frozen part has for the indexes; none if it has nothing, or it
    /// went wrong: then [`Sealed::change`] says so.
    pub pack: Option<Bytes>,
    /// Brings the set to the fold: its position, the seals, and which index lacks one.
    pub change: Arc<dyn Change>,
}

/// What a [`Job`] did.
pub struct Done {
    /// Packs it wrote, by the names it was given.
    pub packs: Vec<(u128, Bytes)>,
    /// What to make of them.
    pub change: Arc<dyn Change>,
    /// The change names a snapshot: every later leader's clock is to start above it, so the log
    /// must have it before the manifest does.
    pub snapshot: bool,
}

/// Work on the indexes that takes a turn between two folds: a merge, or some of a build.
pub trait Job: Send {
    /// The most packs it writes, up to [`MAX_OUTPUTS`](crate::MAX_OUTPUTS); none while the bucket has no
    /// set, for nobody would delete them if it came to nothing.
    fn packs(&self) -> u32;

    /// Does it. `names` has [`Job::packs`] of them. None if it failed.
    fn run(self: Box<Self>, names: Vec<u128>) -> BoxFuture<'static, Option<Done>>;
}

/// The search indexes of one bucket on this node.
pub trait Indexes: Send + Sync {
    /// Seals what `part`, which is about to be folded over `now`, has for the indexes, into the pack
    /// `name`. Only for a bucket whose manifest has a set.
    fn seal<'a>(
        &'a self,
        now: &'a Manifest,
        part: &'a Arc<Frozen>,
        name: u128,
    ) -> BoxFuture<'a, Sealed>;

    /// The job to do next over the manifest `now`, if there is one. `oldest` is the oldest snapshot
    /// open. The folder waits before it asks again after one that failed or changed nothing.
    fn job(
        &self,
        now: Option<&Arc<Manifest>>,
        oldest: Option<Timestamp>,
        at: Timestamp,
    ) -> Option<Box<dyn Job>>;

    /// When to ask for a job again though nothing was committed.
    fn next(&self) -> Option<Timestamp>;
}
