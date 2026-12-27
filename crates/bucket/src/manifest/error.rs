//! What can go wrong with a manifest.

use super::Fence;
use crate::store::StoreError;

/// Why a manifest could not be read or written.
#[derive(Debug)]
pub enum ManifestError {
    /// The store failed, and nothing was written.
    Store(StoreError),
    /// Not a manifest this cell wrote for this bucket.
    Integrity,
    /// Older than one this node saw: a restored or replayed object.
    Regressed,
    /// It names a fold that the group's log does not: another group with this one's keys, such as
    /// a copy of its disk, writes it too.
    Foreign,
    /// Written under a higher epoch or term than this node's.
    Fenced(Fence),
    /// An edit names an object that is, or was, on its way to deletion.
    Retired(u128),
    /// Past [`MAX_BYTES`](super::MAX_BYTES) or another of the limits here: nothing was written.
    TooLarge,
    /// The set of files does not encode or open.
    Set(pscale_sst::Error),
    /// Whether the write took effect is unknown, and stays so for now.
    Ambiguous,
}

impl std::fmt::Display for ManifestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Store(e) => write!(f, "manifest store: {e}"),
            Self::Integrity => write!(f, "not this bucket's manifest"),
            Self::Regressed => write!(f, "a manifest older than one already seen"),
            Self::Foreign => write!(f, "a manifest with a fold that is not in the log"),
            Self::Fenced(by) => write!(f, "fenced by epoch {} term {}", by.epoch, by.term),
            Self::Retired(id) => write!(f, "object {id:032x} is retired"),
            Self::TooLarge => write!(f, "the manifest is too large"),
            Self::Set(e) => write!(f, "manifest SST set: {e}"),
            Self::Ambiguous => write!(f, "the manifest write's outcome is unknown"),
        }
    }
}

impl std::error::Error for ManifestError {}

impl From<StoreError> for ManifestError {
    fn from(e: StoreError) -> Self {
        Self::Store(e)
    }
}
